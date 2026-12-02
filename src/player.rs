// SPDX-License-Identifier: Apache-2.0
//! Playback: playlist, transport, and the feeder thread that keeps the sound
//! card fed.
//!
//! Division of labour:
//!
//! * The **audio callback** (in [`crate::audio::device`]) only drains the ring,
//!   filters and levels.  It never decodes and never allocates.
//! * The **feeder thread** decodes a file once into memory, then copies frames
//!   into the ring as long as there is room, and reports position/level back.
//! * The **GUI** talks to both through [`Player`]: commands go in, events and a
//!   status snapshot come out.  Nothing in the GUI touches the ring directly.
//!
//! A file is decoded completely (a song is a few tens of megabytes), which
//! makes seeking an index calculation.  The **next** file is decoded on a helper
//! thread while the current one plays, so a track change is not a gap: without
//! that, the new track's whole decode time would be silence between two songs —
//! a dropout no underrun counter in this program can even see, because the sound
//! card is simply handed nothing.

use std::collections::VecDeque;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::audio::device::{AudioCore, Counters, OFFERED_RATES, Sink, list_devices};
use crate::audio::ring::{Reader, Writer, ring};
use crate::decode::{self, Decoded};
use crate::dsp::Meter;
use crate::dsp::pump::ProbeSettings;
use crate::presets::Preset;

/// Ask the scheduler to keep the decoding threads behind the sound card.
///
/// A whole-file decode on a spinning disk or a network share is bursty and
/// allocation heavy, and the default nice level puts it next to the audio
/// callback.  Ten steps down costs the decoder nothing measurable and gives
/// the callback room to breathe.
fn background_priority() {
    unsafe {
        libc::setpriority(libc::PRIO_PROCESS, 0, 10);
    }
}

/// How much audio the ring should hold: long enough that a scheduler hiccup
/// stays inaudible, short enough that a knob move is heard immediately.  The
/// ring itself is four times this big.
pub const DEFAULT_TARGET_FILL_SEC: f64 = 0.5;
/// Frames the feeder hands over per step.
const FILL_CHUNK_FRAMES: usize = 4096;
/// Feeder period.
const FEEDER_TICK: Duration = Duration::from_millis(10);

/// Repeat mode.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Repeat {
    /// Stop after the last track.
    #[default]
    None,
    /// Start again from the top.
    All,
    /// Play the current track over and over.
    One,
}

impl Repeat {
    pub fn label(self) -> &'static str {
        match self {
            Repeat::None => "repeat: off",
            Repeat::All => "repeat: all",
            Repeat::One => "repeat: one",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Repeat::None => "none",
            Repeat::All => "all",
            Repeat::One => "one",
        }
    }

    pub fn from_key(key: &str) -> Repeat {
        match key {
            "all" => Repeat::All,
            "one" => Repeat::One,
            _ => Repeat::None,
        }
    }
}

/// Transport state.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum State {
    #[default]
    Stopped,
    Playing,
    Paused,
}

impl fmt::Display for State {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            State::Stopped => "stopped",
            State::Playing => "playing",
            State::Paused => "paused",
        };
        f.write_str(s)
    }
}

/// One playlist entry.
#[derive(Clone, Debug)]
pub struct Track {
    pub path: PathBuf,
    pub title: String,
    pub artist: Option<String>,
    pub album: Option<String>,
    /// Seconds, 0.0 until the file has been decoded once.
    pub duration: f64,
}

impl Track {
    fn from_path(path: PathBuf) -> Track {
        Track {
            title: path
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| path.display().to_string()),
            artist: None,
            album: None,
            duration: 0.0,
            path,
        }
    }

    fn fill_tags(&mut self, d: &Decoded) {
        if let Some(t) = &d.tags.title {
            self.title = t.clone();
        }
        self.artist = d.tags.artist.clone().or_else(|| self.artist.clone());
        self.album = d.tags.album.clone();
        self.duration = d.duration();
    }
}

/// Things that happened, for the GUI to pick up.
#[derive(Clone, Debug)]
pub enum PlayerEvent {
    TrackStarted(usize),
    TrackFinished(usize),
    Stopped,
    Error(String),
    /// Worth a line in the status bar, but not an error: e.g. a filter that had
    /// to be pulled below the Nyquist frequency of a new output rate.
    Notice(String),
    /// The feeder could not open anything more (playlist empty or all broken).
    Idle,
}

/// Snapshot for the GUI (taken under one lock).
#[derive(Clone, Debug, Default)]
pub struct Status {
    pub state: State,
    pub index: i64,
    pub position: f64,
    pub duration: f64,
    pub level: Meter,
    pub underruns: u64,
    pub missing_frames: u64,
    /// Callbacks that found the core locked and emitted silence instead of
    /// waiting for the GUI.
    pub blocked: u64,
    /// Hardware period the callback runs at, in milliseconds.
    pub buffer_ms: f64,
    pub fill_frames: usize,
    pub decoding: bool,
    pub last_error: String,
    pub sample_rate: f64,
    pub device: String,
}

struct Shared {
    status: Status,
    events: VecDeque<PlayerEvent>,
    /// The filter settings the user chose.  They live here and not only in the
    /// audio core, because the core is thrown away and rebuilt whenever the
    /// output device or its rate changes.
    bands: [crate::dsp::Band; crate::dsp::N_BANDS],
    bypass: bool,
}

impl Default for Shared {
    fn default() -> Shared {
        Shared {
            status: Status::default(),
            events: VecDeque::new(),
            bands: [crate::dsp::Band::off(); crate::dsp::N_BANDS],
            bypass: false,
        }
    }
}

enum Cmd {
    Add { paths: Vec<PathBuf>, autoplay: bool },
    Clear,
    PlayIndex(usize),
    Pause,
    Resume,
    Stop,
    Seek(f64),
    Quit,
}

/// Feeder thread: owns the ring producer and the decoded file.
struct Feeder {
    rx: Receiver<Cmd>,
    writer: Writer,
    core: Arc<Mutex<AudioCore>>,
    shared: Arc<Mutex<Shared>>,
    tracks: Vec<Track>,
    order: Vec<usize>,
    cursor_in_order: usize,
    decoded: Option<Arc<Decoded>>,
    /// Already decoded next track (index, audio), prepared on a helper thread.
    pending: Option<(usize, Arc<Decoded>)>,
    /// Handle of the helper thread that is decoding right now.
    prefetch: Option<(usize, Receiver<Arc<Decoded>>)>,
    /// Counter handles that live outside the audio mutex: reading them must
    /// never be one more reason for the callback to find the core busy.
    counters: Counters,
    /// Read cursor inside `decoded`, in frames at the device rate.
    at: usize,
    /// Frames handed to the ring in total (for the position read-out).
    written: u64,
    capacity: usize,
    rate: f64,
    channels: usize,
    playing: bool,
    repeat: Repeat,
    random: bool,
    stop: bool,
}

impl Feeder {
    fn run(mut self) {
        background_priority();
        while !self.stop {
            self.drain_commands();
            if self.playing {
                self.tick();
            }
            self.publish();
            std::thread::sleep(FEEDER_TICK);
        }
        self.writer.close();
    }

    fn drain_commands(&mut self) {
        while let Ok(cmd) = self.rx.try_recv() {
            match cmd {
                Cmd::Add { paths, autoplay } => {
                    let first_new = self.tracks.len();
                    for p in paths {
                        self.tracks.push(Track::from_path(p));
                    }
                    self.rebuild_order();
                    if autoplay && !self.playing && first_new < self.tracks.len() {
                        let target = if self.random {
                            rand_index(self.order.len())
                        } else {
                            first_new
                        };
                        self.play_order(target);
                    }
                }
                Cmd::Clear => {
                    self.playing = false;
                    self.decoded = None;
                    self.tracks.clear();
                    self.order.clear();
                    self.cursor_in_order = 0;
                    self.at = 0;
                    self.written = 0;
                    self.writer.close();
                    self.writer.reopen();
                    self.core.lock().map(|mut c| c.reset()).ok();
                    self.core.lock().map(|c| c.set_active(false)).ok();
                }
                Cmd::PlayIndex(i) => {
                    if i < self.tracks.len() {
                        let pos = self.order.iter().position(|x| *x == i).unwrap_or(0);
                        self.play_order(pos);
                    }
                }
                Cmd::Pause => {
                    if self.playing {
                        self.playing = false;
                        self.core.lock().map(|c| c.set_active(false)).ok();
                        self.push_event(PlayerEvent::Stopped);
                    }
                }
                Cmd::Resume => {
                    if !self.playing && !self.tracks.is_empty() {
                        self.playing = true;
                        self.core.lock().map(|c| c.set_active(true)).ok();
                    }
                }
                Cmd::Stop => {
                    self.playing = false;
                    self.decoded = None;
                    self.at = 0;
                    self.written = 0;
                    self.writer.close();
                    self.writer.reopen();
                    self.core.lock().map(|mut c| c.reset()).ok();
                    self.core.lock().map(|c| c.set_active(false)).ok();
                    self.push_event(PlayerEvent::Stopped);
                }
                Cmd::Seek(seconds) => {
                    if let Some(d) = &self.decoded {
                        let frames = ((seconds.max(0.0) * self.rate) as usize).min(d.frames);
                        self.at = frames;
                        if let Ok(mut core) = self.core.lock() {
                            core.reader.clear_both();
                            core.reset();
                        }
                    }
                }
                Cmd::Quit => {
                    self.stop = true;
                }
            }
        }
    }

    fn rebuild_order(&mut self) {
        self.order = (0..self.tracks.len()).collect();
        if self.random {
            // Deterministic enough for a playlist, cheap: xorshift over indices.
            let mut state = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.subsec_nanos() as u64 | 1)
                .unwrap_or(1);
            for i in (1..self.order.len()).rev() {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                let j = (state % (i as u64 + 1)) as usize;
                self.order.swap(i, j);
            }
        }
    }

    fn play_order(&mut self, position: usize) {
        if self.order.is_empty() {
            self.playing = false;
            return;
        }
        self.cursor_in_order = position % self.order.len();
        self.decoded = None;
        self.at = 0;
        self.written = 0;
        self.writer.close();
        self.writer.reopen();
        if let Ok(mut core) = self.core.lock() {
            // Drop what the old track left in the ring, otherwise a manual
            // "next" keeps playing its tail for a second before the new track
            // is heard on top of it.
            core.reader.clear();
            core.reset();
            core.set_active(true);
        }
        self.prefetch = None;
        self.playing = true;
    }

    fn open_current(&mut self) -> bool {
        if self.decoded.is_some() || self.order.is_empty() {
            return self.decoded.is_some();
        }
        let index = self.order[self.cursor_in_order];
        self.collect_prefetch();
        // The normal case: the next track was decoded while the last one played.
        if let Some((i, d)) = self.pending.take()
            && i == index
        {
            return self.adopt(index, d);
        }
        let path = self.tracks[index].path.clone();
        self.set_decoding(true);
        let started = Instant::now();
        match decode::decode(&path, self.rate as u32) {
            Ok(d) => {
                let _ = started;
                self.adopt(index, Arc::new(d))
            }
            Err(e) => {
                let msg = e.to_string();
                self.push_event(PlayerEvent::Error(msg));
                // Do not get stuck on a broken file.
                self.advance(true);
                false
            }
        }
    }

    /// Take ownership of a decoded track and start feeding it.
    fn adopt(&mut self, index: usize, d: Arc<Decoded>) -> bool {
        self.tracks[index].fill_tags(&d);
        self.tracks[index].duration = d.frames as f64 / self.rate;
        self.decoded = Some(d);
        self.at = 0;
        self.written = 0;
        self.writer.close();
        self.writer.reopen();
        if let Ok(mut core) = self.core.lock() {
            core.reader.clear();
            core.reset();
            core.set_active(true);
        }
        self.push_event(PlayerEvent::TrackStarted(index));
        true
    }

    /// Ask a helper thread to decode the track that comes after this one, so the
    /// transition is not a gap.  One helper at a time: decoding is I/O bound and
    /// two of them only steal each other's cache.
    fn prefetch_next(&mut self) {
        if self.prefetch.is_some() || self.order.is_empty() {
            return;
        }
        let Some(next) = self.next_order() else {
            return;
        };
        let index = self.order[next];
        if self.pending.as_ref().is_some_and(|(i, _)| *i == index) {
            return;
        }
        let path = self.tracks[index].path.clone();
        let rate = self.rate as u32;
        let (tx, rx) = channel::<Arc<Decoded>>();
        let spawned = std::thread::Builder::new()
            .name("nm-prefetch".into())
            .spawn(move || {
                background_priority();
                if let Ok(d) = decode::decode(&path, rate) {
                    let _ = tx.send(Arc::new(d));
                }
            });
        if spawned.is_ok() {
            // Nobody joins this one: it hands its result over the channel and is
            // done with it.  Dropping the handle detaches it.
            self.prefetch = Some((index, rx));
        }
    }

    /// Order position of the track that comes next, or `None` at the end.
    fn next_order(&self) -> Option<usize> {
        let next = self.cursor_in_order + 1;
        if next < self.order.len() {
            Some(next)
        } else if self.repeat == Repeat::All && !self.order.is_empty() {
            Some(0)
        } else {
            None
        }
    }

    /// Pick up a finished prefetch (non-blocking).
    fn collect_prefetch(&mut self) {
        let Some((index, rx)) = &self.prefetch else {
            return;
        };
        match rx.try_recv() {
            Ok(d) => {
                if d.rate == self.rate as u32 {
                    self.pending = Some((*index, d));
                }
                self.prefetch = None;
            }
            Err(TryRecvError::Disconnected) => self.prefetch = None,
            Err(TryRecvError::Empty) => {}
        }
    }

    fn tick(&mut self) {
        if self.decoded.is_none() && !self.open_current() {
            if self.tracks.is_empty() {
                self.playing = false;
                self.push_event(PlayerEvent::Idle);
            }
            return;
        }
        let Some(d) = self.decoded.clone() else {
            return;
        };
        // Hand frames over while there is room.
        while self.at < d.frames {
            let want = (d.frames - self.at).min(FILL_CHUNK_FRAMES);
            let free = self.writer.free();
            if free == 0 {
                break;
            }
            let take = want.min(free);
            let from = self.at * self.channels;
            let wrote = self.writer.write(&d.samples[from..], take);
            if wrote == 0 {
                break;
            }
            self.at += wrote;
            self.written += wrote as u64;
        }

        if self.at >= d.frames && self.writer.free() >= self.capacity {
            // Everything written has been played: the track is over.
            let index = self.order[self.cursor_in_order];
            self.push_event(PlayerEvent::TrackFinished(index));
            self.advance(true);
        } else {
            self.prefetch_next();
        }
        self.set_decoding(false);
    }

    fn advance(&mut self, finished: bool) {
        if finished && self.repeat == Repeat::One {
            self.at = 0;
            self.written = 0;
            self.decoded = None;
            return;
        }
        let next = self.cursor_in_order + 1;
        if next >= self.order.len() {
            if self.repeat == Repeat::All {
                self.play_order(0);
            } else {
                self.playing = false;
                self.decoded = None;
                self.writer.close();
                self.writer.reopen();
                self.core.lock().map(|c| c.set_active(false)).ok();
                self.push_event(PlayerEvent::Stopped);
            }
            return;
        }
        self.play_order(next);
    }

    fn push_event(&mut self, ev: PlayerEvent) {
        if let Ok(mut s) = self.shared.lock() {
            if s.events.len() > 64 {
                s.events.pop_front();
            }
            s.events.push_back(ev);
        }
    }

    fn set_decoding(&mut self, on: bool) {
        if let Ok(mut s) = self.shared.lock() {
            s.status.decoding = on;
        }
    }

    fn publish(&mut self) {
        let mut s = match self.shared.lock() {
            Ok(s) => s,
            Err(_) => return,
        };
        let st = &mut s.status;
        st.index = if self.playing || self.decoded.is_some() {
            self.order
                .get(self.cursor_in_order)
                .copied()
                .map(|i| i as i64)
                .unwrap_or(-1)
        } else {
            -1
        };
        st.state = if self.playing {
            State::Playing
        } else if self.decoded.is_some() && self.at > 0 {
            State::Paused
        } else {
            State::Stopped
        };
        let consumed = self
            .written
            .saturating_sub((self.capacity - self.writer.free()) as u64);
        st.position = consumed as f64 / self.rate.max(1.0);
        st.duration = self
            .decoded
            .as_ref()
            .map(|d| d.frames as f64 / self.rate.max(1.0))
            .unwrap_or(0.0);
        st.fill_frames = self.capacity - self.writer.free();
        // Everything the status line needs comes from atomics now.  The old
        // version locked the audio core a hundred times a minute to copy two
        // counters, and every one of those was a chance for the callback to be
        // told "someone else is in there" — which is a dropout, not a statistic.
        st.underruns = self.counters.underruns.load(Ordering::Relaxed);
        st.missing_frames = self.counters.missing_frames.load(Ordering::Relaxed);
        st.blocked = self.counters.blocked.load(Ordering::Relaxed);
        st.level = Meter {
            peak: f64::from_bits(self.counters.peak_bits.load(Ordering::Relaxed)),
            rms: f64::from_bits(self.counters.rms_bits.load(Ordering::Relaxed)),
        };
    }
}

fn rand_index(n: usize) -> usize {
    if n <= 1 {
        return 0;
    }
    let mut state = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as u64 | 1)
        .unwrap_or(1);
    state ^= state << 13;
    state ^= state >> 7;
    state ^= state << 17;
    (state % n as u64) as usize
}

/// Where the audio should go.
#[derive(Clone, Debug, PartialEq)]
pub struct Output {
    /// `None` = system default device.
    pub device_id: Option<String>,
    pub rate: u32,
    /// Hardware period in milliseconds (`0` = [`crate::audio::device::DEFAULT_BUFFER_MS`]).  Bigger is
    /// safer against dropouts, more latency.
    pub buffer_ms: u32,
    /// Run everything but the sound card: the audio is decoded and filtered,
    /// then consumed by a clock.  Used by `--no-sound` and by the tests.
    pub silent: bool,
}

impl Default for Output {
    fn default() -> Self {
        Output {
            device_id: None,
            rate: 48000,
            buffer_ms: 0,
            silent: std::env::var("NM_NO_SOUND").is_ok(),
        }
    }
}

/// The player as the GUI sees it.
pub struct Player {
    sink: Option<Sink>,
    core: Arc<Mutex<AudioCore>>,
    shared: Arc<Mutex<Shared>>,
    tx: Option<Sender<Cmd>>,
    thread: Option<JoinHandle<()>>,
    /// Consumes the ring at wall-clock rate when there is no sound card.
    drain: Option<(JoinHandle<()>, Arc<AtomicBool>)>,
    output: Output,
    tracks: Vec<Track>,
    repeat: Repeat,
    random: bool,
    volume: f64,
    knee: f64,
    probe: ProbeSettings,
    /// Highest probe frequency the open output can render without aliasing.
    /// Cached: the probe panel asks once per frame, and the audio mutex is not
    /// a door to walk through sixty times a second.
    probe_limit: f64,
    last_error: String,
}

impl Default for Player {
    fn default() -> Self {
        Self::new()
    }
}

impl Player {
    /// Open the default output (or whatever `NM_NO_SOUND=1` implies: nothing).
    pub fn new() -> Player {
        Player::with_output(Output::default())
    }

    pub fn with_output(output: Output) -> Player {
        let probe_limit = crate::dsp::pump::probe_limit(output.rate as f64);
        let mut p = Player {
            sink: None,
            core: dummy_core(),
            shared: Arc::new(Mutex::new(Shared::default())),
            tx: None,
            thread: None,
            drain: None,
            output,
            tracks: Vec::new(),
            repeat: Repeat::None,
            random: false,
            volume: 1.0,
            knee: 0.92,
            probe: ProbeSettings::default(),
            probe_limit,
            last_error: String::new(),
        };
        p.rebuild_sink();
        p
    }

    /// Open (or re-open) the sink plus feeder thread.
    fn rebuild_sink(&mut self) -> bool {
        self.shutdown_thread();
        let (volume, knee, probe) = (self.volume, self.knee, self.probe);
        let (bands, bypass) = (self.bands(), self.bypass());
        let build = move |channels: usize, rate: f64, reader: Reader| {
            let mut engine = crate::dsp::EqEngine::new(rate, channels);
            // The new core starts flat: put the stored filters back in, or the
            // EQ would silently be off after every device change.  A band whose
            // frequency the new rate cannot represent is pulled down to the
            // limit instead of being dropped — the mirror in `Shared` is updated
            // with what was actually built, so plot and sound stay the same.
            let limit = engine.freq_limit();
            for (i, b) in bands.iter().enumerate() {
                let mut b = *b;
                b.freq = b.freq.clamp(10.0, limit);
                let _ = engine.set_band(i, &b);
            }
            engine.set_bypass(bypass);
            let mut pump = crate::dsp::pump::Pump::new(rate);
            pump.set_gain(volume);
            pump.set_knee(knee);
            let mut core = AudioCore::new(engine, pump, reader, channels, rate);
            // Through AudioCore, not straight into the pump: the tone's level is
            // measured behind the filters, so the chain has to be folded in.
            core.set_probe(probe);
            core
        };
        let (sink, writer, core, rate, channels, device_name, counters, buffer_ms) =
            if self.output.silent {
                let rate = self.output.rate as f64;
                let channels = 2usize;
                let cap = (rate * DEFAULT_TARGET_FILL_SEC * 4.0).max(4096.0) as usize;
                let (writer, reader) = ring(cap, channels);
                let core = Arc::new(Mutex::new(build(channels, rate, reader)));
                let counters = core
                    .lock()
                    .map(|c| c.counters())
                    .unwrap_or_else(|_| Counters::default());
                (
                    None,
                    writer,
                    core,
                    rate,
                    channels,
                    "silent (no sound card)".to_string(),
                    counters,
                    0.0,
                )
            } else {
                match Sink::open(
                    self.output.device_id.as_deref(),
                    self.output.rate,
                    self.output.buffer_ms,
                    build,
                ) {
                    Ok((sink, writer)) => {
                        let core = Arc::clone(&sink.core);
                        let name = sink.device_name.clone();
                        let rate = sink.sample_rate;
                        let channels = sink.channels;
                        let counters = sink.counters.clone();
                        let buffer_ms = sink.buffer_frames as f64 * 1000.0 / rate.max(1.0);
                        (
                            Some(sink),
                            writer,
                            core,
                            rate,
                            channels,
                            name,
                            counters,
                            buffer_ms,
                        )
                    }
                    Err(e) => {
                        self.last_error = format!("cannot open output: {e}");
                        if let Ok(mut s) = self.shared.lock() {
                            s.status.last_error = self.last_error.clone();
                            s.status.device = format!("no output ({e})");
                        }
                        return false;
                    }
                }
            };
        self.last_error.clear();
        let capacity = writer.capacity();
        // What the engine actually accepted may differ from what the user set
        // (a 16 kHz filter does not exist at an 8 kHz output), and the probe
        // frequency has to stay below the new Nyquist as well.
        let fitted = core
            .lock()
            .map(|c| c.engine.bands())
            .unwrap_or_else(|_| self.bands());
        let limit = crate::dsp::pump::probe_limit(rate);
        self.probe_limit = limit;
        self.probe = self.probe.clamped_to(limit);
        {
            let mut s = self.shared.lock().unwrap();
            if s.bands != fitted {
                s.events.push_back(PlayerEvent::Notice(format!(
                    "filter frequencies adapted to {:.0} Hz output",
                    rate
                )));
                s.bands = fitted;
            }
            s.status.sample_rate = rate;
            s.status.device = device_name.clone();
            s.status.buffer_ms = buffer_ms;
            s.status.last_error.clear();
        }
        let (tx, rx) = channel::<Cmd>();
        let shared = Arc::clone(&self.shared);
        let feeder = Feeder {
            rx,
            writer,
            core: Arc::clone(&core),
            shared,
            tracks: std::mem::take(&mut self.tracks),
            order: Vec::new(),
            cursor_in_order: 0,
            decoded: None,
            pending: None,
            prefetch: None,
            counters,
            at: 0,
            written: 0,
            capacity,
            rate,
            channels,
            playing: false,
            repeat: self.repeat,
            random: self.random,
            stop: false,
        };
        let thread = std::thread::Builder::new()
            .name("nm-feeder".into())
            .spawn(move || feeder.run())
            .expect("spawn feeder thread");
        self.sink = sink;
        if self.output.silent {
            let stop = Arc::new(AtomicBool::new(false));
            let c = Arc::clone(&core);
            let s = Arc::clone(&stop);
            let handle = std::thread::Builder::new()
                .name("nm-drain".into())
                .spawn(move || drain_loop(c, s))
                .expect("spawn drain thread");
            self.drain = Some((handle, stop));
        }
        self.core = core;
        self.tx = Some(tx);
        self.thread = Some(thread);
        true
    }

    fn shutdown_thread(&mut self) {
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(Cmd::Quit);
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        if let Some((handle, stop)) = self.drain.take() {
            stop.store(true, Ordering::Relaxed);
            let _ = handle.join();
        }
        self.sink = None;
    }

    fn send(&self, cmd: Cmd) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(cmd);
        }
    }

    // ------------------------------------------------------------ playlist
    pub fn add_paths(&mut self, paths: &[PathBuf], autoplay: bool) -> usize {
        let files = decode::expand_paths(paths);
        if files.is_empty() {
            return 0;
        }
        let n = files.len();
        self.tracks
            .extend(files.iter().cloned().map(Track::from_path));
        self.send(Cmd::Add {
            paths: files,
            autoplay,
        });
        n
    }

    pub fn clear(&mut self) {
        self.tracks.clear();
        self.send(Cmd::Clear);
    }

    pub fn tracks(&self) -> &[Track] {
        &self.tracks
    }

    pub fn take_tracks(&mut self) -> Vec<Track> {
        std::mem::take(&mut self.tracks)
    }

    pub fn set_tracks(&mut self, tracks: Vec<Track>) {
        let paths: Vec<PathBuf> = tracks.iter().map(|t| t.path.clone()).collect();
        self.tracks = tracks;
        self.send(Cmd::Clear);
        self.send(Cmd::Add {
            paths,
            autoplay: false,
        });
    }

    pub fn move_row(&mut self, from: usize, to: usize) {
        if from >= self.tracks.len() {
            return;
        }
        let to = to.min(self.tracks.len() - 1);
        if from == to {
            return;
        }
        let item = self.tracks.remove(from);
        self.tracks.insert(to, item);
        // The feeder needs the same order: rebuild by re-sending.
        let paths: Vec<PathBuf> = self.tracks.iter().map(|t| t.path.clone()).collect();
        self.send(Cmd::Clear);
        self.send(Cmd::Add {
            paths,
            autoplay: false,
        });
    }

    pub fn remove_row(&mut self, row: usize) {
        if row >= self.tracks.len() {
            return;
        }
        self.tracks.remove(row);
        let paths: Vec<PathBuf> = self.tracks.iter().map(|t| t.path.clone()).collect();
        self.send(Cmd::Clear);
        self.send(Cmd::Add {
            paths,
            autoplay: false,
        });
    }

    pub fn repeat(&self) -> Repeat {
        self.repeat
    }

    pub fn set_repeat(&mut self, r: Repeat) {
        self.repeat = r;
        self.send_repeat();
    }

    pub fn random(&self) -> bool {
        self.random
    }

    pub fn set_random(&mut self, on: bool) {
        self.random = on;
        self.send_repeat();
    }

    fn send_repeat(&mut self) {
        // The feeder keeps its own copy; simplest correct way is to hand it the
        // current playlist again.
        let paths: Vec<PathBuf> = self.tracks.iter().map(|t| t.path.clone()).collect();
        let was = self.status();
        self.send(Cmd::Clear);
        self.send(Cmd::Add {
            paths,
            autoplay: false,
        });
        if was.state == State::Playing && was.index >= 0 {
            self.play_index(was.index as usize);
        }
    }

    // ------------------------------------------------------------ transport
    pub fn play(&mut self) {
        if self.tracks.is_empty() {
            return;
        }
        let st = self.status();
        if st.state == State::Paused {
            self.send(Cmd::Resume);
        } else {
            let index = if st.index >= 0 {
                st.index as usize
            } else if self.random {
                rand_index(self.tracks.len())
            } else {
                0
            };
            self.send(Cmd::PlayIndex(index));
        }
    }

    pub fn play_index(&mut self, index: usize) {
        if index < self.tracks.len() {
            self.send(Cmd::PlayIndex(index));
        }
    }

    pub fn pause(&mut self) {
        self.send(Cmd::Pause);
    }

    pub fn toggle_play(&mut self) {
        match self.status().state {
            State::Playing => self.pause(),
            _ => self.play(),
        }
    }

    pub fn stop(&mut self) {
        self.send(Cmd::Stop);
    }

    pub fn seek(&mut self, seconds: f64) {
        self.send(Cmd::Seek(seconds));
    }

    pub fn nudge(&mut self, delta: f64) {
        let st = self.status();
        let to = (st.position + delta).clamp(0.0, st.duration);
        self.seek(to);
    }

    /// Next track in list order (respects shuffle).
    pub fn next(&mut self) {
        let st = self.status();
        if self.tracks.is_empty() {
            return;
        }
        let cur = if st.index >= 0 { st.index as usize } else { 0 };
        self.play_index((cur + 1) % self.tracks.len());
    }

    pub fn prev(&mut self) {
        let st = self.status();
        if self.tracks.is_empty() {
            return;
        }
        let cur = if st.index >= 0 { st.index as usize } else { 0 };
        // Like every other player: restart if we are already past 3 seconds.
        if st.position > 3.0 {
            self.seek(0.0);
            return;
        }
        self.play_index((cur + self.tracks.len() - 1) % self.tracks.len());
    }

    // ------------------------------------------------------- filter & level
    fn with_core<T>(&self, f: impl FnOnce(&mut AudioCore) -> T) -> Option<T> {
        self.core.lock().ok().map(|mut g| f(&mut g))
    }

    /// Remember a band and hand it to the output if one is open.  The filter is
    /// validated here, so a wrong value is reported even while no sound card is
    /// running.
    pub fn set_band(
        &self,
        index: usize,
        band: &crate::dsp::Band,
    ) -> Result<(), crate::dsp::EqError> {
        if index >= crate::dsp::N_BANDS {
            return Err(crate::dsp::EqError::BadIndex(index));
        }
        band.validate()?;
        if let Ok(mut s) = self.shared.lock() {
            s.bands[index] = *band;
        }
        match self.with_core(|c| c.set_band(index, band)) {
            Some(result) => result,
            None => Ok(()),
        }
    }

    pub fn band(&self, index: usize) -> crate::dsp::Band {
        self.bands()
            .get(index)
            .copied()
            .unwrap_or(crate::dsp::Band::off())
    }

    pub fn bands(&self) -> [crate::dsp::Band; crate::dsp::N_BANDS] {
        self.shared
            .lock()
            .map(|s| s.bands)
            .unwrap_or([crate::dsp::Band::off(); crate::dsp::N_BANDS])
    }

    pub fn set_bypass(&self, on: bool) {
        if let Ok(mut s) = self.shared.lock() {
            s.bypass = on;
        }
        self.with_core(|c| {
            c.set_bypass(on);
        });
    }

    /// Biggest boost the filters ask for anywhere in the audio band.  Above a
    /// few dB the level stage starts folding the peaks, which is what a
    /// "crackling" sound usually is.
    pub fn peak_boost_db(&self) -> f64 {
        self.with_core(|c| c.peak_boost_db()).unwrap_or(0.0)
    }

    pub fn bypass(&self) -> bool {
        self.shared.lock().map(|s| s.bypass).unwrap_or(false)
    }

    pub fn response_db(&self, freq: f64) -> f64 {
        self.with_core(|c| c.engine.response_db(freq))
            .unwrap_or(0.0)
    }

    pub fn sample_rate(&self) -> f64 {
        self.with_core(|c| c.engine.sample_rate())
            .unwrap_or(self.output.rate as f64)
    }

    pub fn set_volume(&mut self, gain: f64) {
        self.volume = gain.clamp(0.0, 2.0);
        self.with_core(|c| c.pump.set_gain(self.volume));
    }

    pub fn volume(&self) -> f64 {
        self.volume
    }

    pub fn set_volume_db(&mut self, db: f64) {
        self.set_volume(crate::dsp::pump::db_to_lin(db));
    }

    pub fn set_knee(&mut self, knee: f64) {
        self.knee = knee.clamp(0.0, 0.99);
        self.with_core(|c| c.pump.set_knee(self.knee));
    }

    pub fn knee(&self) -> f64 {
        self.knee
    }

    pub fn set_probe(&mut self, settings: ProbeSettings) {
        self.probe = settings.clamped_to(self.probe_limit());
        let p = self.probe;
        self.with_core(|c| c.set_probe(p));
    }

    /// Highest probe frequency the current output can render without aliasing.
    /// Read from a plain field: the same number the pump uses, but the probe
    /// panel may ask for it every frame without crowding the audio thread.
    pub fn probe_limit(&self) -> f64 {
        self.probe_limit
    }

    /// Move the probe by whole octaves relative to the frequency it has now —
    /// the "octave up / octave down" buttons.  The output does the arithmetic
    /// because only it knows its own Nyquist limit and what the filters are
    /// doing to the tone right now.
    pub fn probe_octave(&mut self, octaves: i32) {
        self.with_core(|c| c.probe_octave(octaves));
        if let Some(p) = self.with_core(|c| c.pump.probe()) {
            self.probe = p;
        }
    }

    /// The probe as it is set, always clamped to what the output can do.
    pub fn probe(&self) -> ProbeSettings {
        self.probe
    }

    /// Apply a whole preset (bands, volume, knee, probe).
    pub fn apply_preset(&mut self, preset: &Preset) -> Result<(), crate::dsp::EqError> {
        let bands = preset.band_array();
        let limit = self.with_core(|c| c.engine.freq_limit()).unwrap_or(22050.0);
        for (i, b) in bands.iter().enumerate() {
            // A preset written at 48 kHz may contain frequencies an 8 kHz output
            // cannot represent; move them to the limit instead of failing.
            let mut b = *b;
            b.freq = b.freq.clamp(10.0, b.freq_ceiling(limit));
            self.set_band(i, &b)?;
        }
        if let Some(v) = preset.volume {
            self.set_volume(v);
        }
        if let Some(k) = preset.knee {
            self.set_knee(k);
        }
        if let Some(p) = preset.probe {
            self.set_probe(p);
        }
        if let Some(r) = &preset.repeat {
            self.repeat = Repeat::from_key(r);
            self.send_repeat();
        }
        Ok(())
    }

    /// Snapshot of the current state as a preset ("Last Settings").
    pub fn current_state(&self) -> Preset {
        Preset {
            schema: crate::presets::SCHEMA,
            name: crate::presets::LAST_SETTINGS_NAME.into(),
            bands: self.bands().to_vec(),
            volume: Some(self.volume),
            knee: Some(self.knee),
            probe: Some(self.probe),
            repeat: Some(self.repeat.key().to_string()),
            comment: None,
            created: Some(Preset::now()),
        }
    }

    // ------------------------------------------------------------- output
    pub fn output(&self) -> &Output {
        &self.output
    }

    pub fn set_output(&mut self, output: Output) -> Result<(), String> {
        if output == self.output {
            return Ok(());
        }
        let st = self.status();
        let resume = st.state == State::Playing;
        let index = st.index;
        let position = st.position;
        let old = std::mem::replace(&mut self.output, output.clone());
        self.output = output;
        if !self.rebuild_sink() {
            self.output = old;
            // Bring the old output back so the user is not left in silence.
            self.rebuild_sink();
            return Err(self.last_error.clone());
        }
        if index >= 0 {
            self.play_index(index as usize);
            if position > 0.5 {
                self.seek(position);
            }
            if !resume {
                self.pause();
            }
        }
        Ok(())
    }

    pub fn devices() -> Vec<crate::audio::device::DeviceInfo> {
        list_devices()
    }

    pub fn offered_rates() -> [u32; 4] {
        OFFERED_RATES
    }

    pub fn backend() -> String {
        crate::audio::device::backend_name()
    }

    // ------------------------------------------------------------- reports
    pub fn status(&self) -> Status {
        match self.shared.lock() {
            Ok(s) => s.status.clone(),
            Err(_) => Status::default(),
        }
    }

    pub fn drain_events(&self) -> Vec<PlayerEvent> {
        let mut out = Vec::new();
        if let Ok(mut s) = self.shared.lock() {
            while let Some(ev) = s.events.pop_front() {
                out.push(ev);
            }
        }
        out
    }

    pub fn last_error(&self) -> &str {
        &self.last_error
    }

    pub fn is_ready(&self) -> bool {
        self.tx.is_some()
    }

    pub fn underruns(&self) -> u64 {
        self.status().underruns
    }

    /// Seconds of audio currently sitting in the ring.
    pub fn fill_seconds(&self) -> f64 {
        let st = self.status();
        st.fill_frames as f64 / st.sample_rate.max(1.0)
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.shutdown_thread();
    }
}

/// Placeholder core used before any device is open (keeps `Player` free of
/// `Option` in the filter code paths).
/// Wall-clock consumer used when there is no sound card.
fn drain_loop(core: Arc<Mutex<AudioCore>>, stop: Arc<AtomicBool>) {
    let mut scratch = vec![0.0f32; 2048 * 2];
    let mut played: f64 = 0.0;
    let mut clock = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        crate::player::sleep(10);
        let mut g = match core.lock() {
            Ok(g) => g,
            Err(_) => break,
        };
        if !g.active.load(Ordering::Relaxed) {
            // Paused: the real sink would simply stop consuming.
            clock = Instant::now();
            played = 0.0;
            continue;
        }
        let elapsed = (Instant::now() - clock).as_secs_f64() * g.sample_rate;
        let want = (elapsed - played).max(0.0) as usize;
        let have = g.reader.available();
        if have == 0 {
            // Nothing to do; keep the clock in sync instead of burst-reading.
            clock = Instant::now();
            played = 0.0;
            continue;
        }
        let nch = g.channels.max(1);
        let mut left = want.min(have);
        while left > 0 {
            let n = left.min(scratch.len() / nch);
            if n == 0 {
                break;
            }
            g.render(&mut scratch[..n * nch], n);
            left -= n;
        }
        played += (want.min(have) - left) as f64;
    }
}

fn dummy_core() -> Arc<Mutex<AudioCore>> {
    Arc::new(Mutex::new(AudioCore::new(
        crate::dsp::EqEngine::new(48000.0, 2),
        crate::dsp::pump::Pump::new(48000.0),
        crate::audio::ring::ring(1024, 2).1,
        2,
        48000.0,
    )))
}

/// Write a playlist file (one path per line, `#` comments allowed).
pub fn save_playlist(path: &Path, tracks: &[Track]) -> Result<(), String> {
    let mut text = String::from("# notchedmusic playlist v1\n");
    for t in tracks {
        text.push_str(&t.path.display().to_string());
        text.push('\n');
    }
    std::fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))
}

/// Read a playlist file; relative paths resolve against the file's directory.
pub fn load_playlist(path: &Path) -> Vec<PathBuf> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let base = path.parent().unwrap_or(Path::new(".")).to_path_buf();
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let p = PathBuf::from(line);
        let p = if p.is_absolute() { p } else { base.join(p) };
        if p.exists() {
            out.push(p);
        }
    }
    out
}

/// Silence the feeder for a while (used by the tests to keep timing sane).
pub fn sleep(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}
