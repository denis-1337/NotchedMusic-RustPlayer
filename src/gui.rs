// SPDX-License-Identifier: Apache-2.0
//! The window: playlist, transport, three filter panels, response plot, probe
//! tone, presets and audio settings.
//!
//! Everything here is immediate mode: the widgets are rebuilt every frame from
//! `self.bands` (a mirror of what the audio thread is running) and from
//! `self.status` (a snapshot taken from the player 10–20 times a second).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use eframe::CreationContext;
use egui::{Align2, Color32, Key, RichText, ScrollArea, TextEdit, Ui, Window, vec2};

use crate::decode;
use crate::dsp::{Band, FilterKind, MAX_ORDER, N_BANDS};
use crate::player::{
    Output, Player, PlayerEvent, Repeat, State, Status, Track, load_playlist, save_playlist,
};
use crate::plot::{self, band_color};
use crate::presets::{self, Preset, PresetInfo};
use crate::{PROJECT_URL, VERSION};

/// Skip length of the ← / → keys, in seconds.
const SEEK_SEC: f64 = 5.0;

/// Smallest window the shell will accept.  The layout is built to survive this:
/// sliders and hints step aside, the rows wrap, and the playlist can be hidden.
///
/// The height is that small on purpose: a filter panel row is about 120 px, the
/// transport bar 25 and the menu bar 24, so six panels plus a still readable
/// curve fit into a 330 px window — which is what a small target screen offers
/// once its taskbar is gone.
pub const MIN_WINDOW: [f32; 2] = [470.0, 330.0];

/// Whether the three filter panels have to give up their sliders and hints.
///
/// Width one filter panel needs to show its sliders and readouts usefully.
pub const FILTER_PANEL_MIN_PX: f32 = 185.0;

/// Reference: three panels side by side is what a normal window has to offer; if
/// even that does not fit, the panels lose their sliders and are stacked two per
/// row.
pub const FILTER_COLUMNS: usize = 3;

/// How much vertical room the whole filter area needs before two rows of panels
/// are worth the scroll: two rows of panels plus the probe row plus a curve that
/// can still be read.  Below this every filter goes into one row, which is what
/// keeps the window short on a small screen.
pub const TALL_ENOUGH_FOR_TWO_ROWS: f32 = 780.0;

/// How many filter panels fit side by side, given both directions.
///
/// A short window cannot pay for two rows of panels: the curve would have to
/// shrink until it is no longer readable.  Below [`TALL_ENOUGH_FOR_TWO_ROWS`]
/// all six go into one row and become narrow, which is what a 1024 × 560 screen
/// needs — the same panels a wide window shows as three in two rows.
pub fn filter_columns(available_width: f32, available_height: f32, sliders_on: bool) -> usize {
    if filters_narrow(available_width, sliders_on) {
        return 2;
    }
    if available_height < TALL_ENOUGH_FOR_TWO_ROWS {
        return crate::dsp::N_BANDS;
    }
    if available_width >= FILTER_COLUMNS as f32 * 410.0 {
        crate::dsp::N_BANDS
    } else {
        FILTER_COLUMNS
    }
}

/// Width-only view of the same rule, used by the tests.
pub fn filters_per_row(available_width: f32, sliders_on: bool) -> usize {
    filter_columns(available_width, f32::INFINITY, sliders_on)
}

/// True when the panels are too thin for their sliders, so the numeric fields
/// have to carry everything alone.  `sliders_on` is the user's switch in the
/// View menu.
pub fn filters_narrow(available_width: f32, sliders_on: bool) -> bool {
    if !sliders_on {
        return true;
    }
    available_width / (FILTER_COLUMNS as f32) < FILTER_PANEL_MIN_PX
}

/// The two octave buttons of a filter, on whatever row has room for them.
///
/// They always move relative to the frequency the band has right now: the quick
/// way to walk a rumble from 100 Hz down to 50 or a hum from 50 up to 400.
fn octave_buttons(ui: &mut egui::Ui, band: &mut Band, cap: f64) {
    for oct in [-1, 1] {
        let next = crate::dsp::pump::octave(band.freq, oct, cap);
        let text = if oct < 0 { "÷2" } else { "×2" };
        if ui
            .button(text)
            .on_hover_text(format!(
                "one octave {} → {} Hz",
                if oct < 0 { "down" } else { "up" },
                next.round()
            ))
            .clicked()
        {
            band.freq = next;
        }
    }
}

// --------------------------------------------------------------- settings ---

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
// Older `settings.json` files simply do not have the newer keys, and they must
// still load — a missing field falls back to the default below.
#[serde(default)]
pub struct Settings {
    pub device_id: Option<String>,
    pub rate: u32,
    pub volume: f64,
    pub knee: f64,
    pub window: [f32; 2],
    pub last_dir: String,
    pub preset: String,
    /// Show the playlist panel on the left (`Ctrl+P`).
    pub show_playlist: bool,
    /// Show sliders in the filter panels; off automatically when narrow.
    pub sliders: bool,
    /// Hardware period in milliseconds (`0` = the program's choice).
    pub buffer_ms: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            device_id: None,
            rate: 48000,
            volume: 1.0,
            knee: 0.92,
            window: [1024.0, 640.0],
            last_dir: default_music_dir(),
            preset: String::new(),
            show_playlist: true,
            sliders: true,
            buffer_ms: 0,
        }
    }
}

fn default_music_dir() -> String {
    std::env::var("HOME")
        .map(|h| {
            let music = PathBuf::from(&h).join("Music");
            if music.is_dir() {
                music.display().to_string()
            } else {
                h
            }
        })
        .unwrap_or_else(|_| ".".into())
}

fn settings_path() -> PathBuf {
    presets::user_config_dir().join("settings.json")
}

fn load_settings() -> Settings {
    std::fs::read_to_string(settings_path())
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn write_settings(s: &Settings) {
    if let Ok(text) = serde_json::to_string_pretty(s) {
        let path = settings_path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, text);
    }
}

// -------------------------------------------------------------------- app ---

pub struct App {
    player: Player,
    settings: Settings,
    bands: [Band; N_BANDS],
    selected: usize,
    drag: Option<usize>,
    status: Status,
    tracks: Vec<Track>,
    sel_row: Option<usize>,
    preset_cache: Vec<PresetInfo>,
    active_preset: String,
    devices: Vec<crate::audio::device::DeviceInfo>,
    // dialogs
    show_shortcuts: bool,
    show_about: bool,
    browse: Option<Browse>,
    save_list: Option<String>,
    load_list: Option<String>,
    preset_name: Option<String>,
    delete_preset: Option<String>,
    // feedback
    flash: String,
    flash_at: Option<Instant>,
    error: Option<String>,
    last_poll: Instant,
    dirty_since: Option<Instant>,
    saved_at: Option<Instant>,
    muted: bool,
    volume_before_mute: f64,
    /// Cached boost sweep over the mirrored bands, with the fingerprint of the
    /// settings it was computed from.  Sweeping the chain on every frame — as
    /// the warning used to — was a sure way to interrupt the sound card.
    boost: f64,
    boost_sig: u64,
    /// The plot's response curves, cached between frames for the same reason.
    curves: plot::Curves,
    /// `--shot`: write one frame to this file and exit.
    shot: Option<PathBuf>,
    shot_sent: bool,
    shot_done: std::sync::Arc<std::sync::atomic::AtomicBool>,
    // Height the filter area asked for in the previous frame; the curve is
    // sized from it.  Zero means "never measured".
    filter_h: f32,
    frames: usize,
    /// Tags and lengths found by the background lookup, by file.
    meta: HashMap<PathBuf, Meta>,
    meta_job: Sender<Vec<PathBuf>>,
    meta_done: Receiver<(PathBuf, Meta)>,
}

/// What the background lookup reads out of a file header.
#[derive(Clone, Default)]
struct Meta {
    title: Option<String>,
    artist: Option<String>,
    album: Option<String>,
    duration: f64,
}

/// Simple built-in file browser (no portal dependency, works on Wayland).
/// Simple built-in file browser (no portal dependency, works on Wayland).
struct Browse {
    dir: PathBuf,
}

impl App {
    pub fn new(
        paths: Vec<PathBuf>,
        preset: Option<String>,
        mut output: Output,
        no_sound: bool,
        shot: Option<PathBuf>,
    ) -> App {
        let mut settings = load_settings();
        if output.device_id.is_none() {
            output.device_id = settings.device_id.clone();
        } else {
            settings.device_id = output.device_id.clone();
        }
        if output.rate == 0 {
            output.rate = settings.rate;
        } else {
            settings.rate = output.rate;
        }
        if output.buffer_ms == 0 {
            output.buffer_ms = settings.buffer_ms;
        } else {
            settings.buffer_ms = output.buffer_ms;
        }
        output.silent = no_sound;

        let player = Player::with_output(output);
        // Tags and lengths come from a helper thread: opening one file is
        // cheap, but a few hundred of them would freeze the window.
        let (meta_tx, meta_job_rx) = channel::<Vec<PathBuf>>();
        let (done_tx, meta_rx) = channel();
        std::thread::Builder::new()
            .name("nm-meta".into())
            .spawn(move || {
                while let Ok(batch) = meta_job_rx.recv() {
                    for path in batch {
                        let (tags, duration) = decode::peek(&path);
                        let meta = Meta {
                            title: tags.title,
                            artist: tags.artist,
                            album: tags.album,
                            duration,
                        };
                        if done_tx.send((path, meta)).is_err() {
                            return;
                        }
                    }
                }
            })
            .ok();

        let mut app = App {
            player,
            status: Status::default(),
            bands: [Band::off(); crate::dsp::N_BANDS],
            selected: 0,
            drag: None,
            tracks: Vec::new(),
            sel_row: None,
            preset_cache: Vec::new(),
            active_preset: String::new(),
            devices: Vec::new(),
            show_shortcuts: false,
            show_about: false,
            browse: None,
            save_list: None,
            load_list: None,
            preset_name: None,
            delete_preset: None,
            flash: String::new(),
            flash_at: None,
            error: None,
            last_poll: Instant::now(),
            dirty_since: None,
            saved_at: None,
            muted: false,
            volume_before_mute: 1.0,
            boost: 0.0,
            curves: plot::Curves::new(),
            // A value no real settings fingerprint can produce, so the first
            // frame always computes.
            boost_sig: u64::MAX,
            shot,
            filter_h: 0.0,
            shot_sent: false,
            shot_done: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            frames: 0,
            meta: HashMap::new(),
            meta_job: meta_tx,
            meta_done: meta_rx,
            settings: settings.clone(),
        };

        // Start-up preset: command line, then the stored one, then the factory
        // preset with the 4 kHz notch at Q 2.8.
        let start = preset
            .as_deref()
            .and_then(|name| {
                presets::load_all()
                    .into_iter()
                    .find(|p| p.preset.name.eq_ignore_ascii_case(name))
                    .map(|p| p.preset)
                    // The built-in filter is not a file, so ask for it by name and
                    // it arrives — without this a fresh install silently falls back
                    // to whatever the stored state was.
                    .or_else(|| {
                        let factory = Preset::factory();
                        factory.name.eq_ignore_ascii_case(name).then_some(factory)
                    })
            })
            .or_else(presets::load_last_settings)
            .unwrap_or_else(Preset::factory);
        let name = start.name.clone();
        if let Err(e) = app.player.apply_preset(&start) {
            app.error = Some(format!("preset \"{name}\": {e}"));
        }
        app.settings.volume = start.volume.unwrap_or(app.settings.volume);
        app.settings.knee = start.knee.unwrap_or(app.settings.knee);
        app.active_preset = name;
        app.bands = app.player.bands();
        app.devices = Player::devices();
        app.preset_cache = presets::load_all();
        if !paths.is_empty() {
            app.add_paths(&paths);
        }
        app
    }

    // ------------------------------------------------------------ playlist --

    /// Add files or folders.  A list that was still empty starts right away,
    /// and so does adding while something is already playing; adding to a
    /// stopped list leaves the current track alone.
    fn add_paths(&mut self, paths: &[PathBuf]) {
        let was_empty = self.player.tracks().is_empty();
        let playing = matches!(self.status.state, State::Playing);
        let n = self.player.add_paths(paths, was_empty || playing);
        self.tracks = self.player.tracks().to_vec();
        if n > 0 {
            self.probe_meta(paths);
            self.apply_meta();
        }
        if n == 0 {
            self.flash("no playable audio file found there");
        } else {
            self.flash(&format!("added {n} file{}", if n == 1 { "" } else { "s" }));
        }
    }

    /// Ask the helper thread for tags and lengths of everything in `paths`
    /// (folders are expanded here, the thread only ever sees single files).
    fn probe_meta(&self, paths: &[PathBuf]) {
        let files = decode::expand_paths(paths);
        let _ = self.meta_job.send(files);
    }

    /// Copy whatever the helper thread found into the visible rows.
    fn apply_meta(&mut self) {
        while let Ok((path, meta)) = self.meta_done.try_recv() {
            self.meta.insert(path, meta);
        }
        if self.meta.is_empty() {
            return;
        }
        for row in &mut self.tracks {
            let Some(meta) = self.meta.get(&row.path) else {
                continue;
            };
            if let Some(title) = &meta.title {
                row.title.clone_from(title);
            }
            if row.artist.is_none() {
                row.artist.clone_from(&meta.artist);
            }
            if row.album.is_none() {
                row.album.clone_from(&meta.album);
            }
            if row.duration <= 0.0 && meta.duration > 0.0 {
                row.duration = meta.duration;
            }
        }
    }

    fn remove_row(&mut self, row: usize) {
        self.player.remove_row(row);
        self.tracks = self.player.tracks().to_vec();
        self.sel_row = None;
    }

    fn move_row(&mut self, from: usize, to: usize) {
        self.player.move_row(from, to);
        self.tracks = self.player.tracks().to_vec();
        self.sel_row = Some(to);
    }

    // -------------------------------------------------------------- filters --

    fn apply_band(&mut self, index: usize, band: Band) {
        match self.player.set_band(index, &band) {
            Ok(()) => {
                self.bands[index] = band;
                self.error = None;
                self.touch();
            }
            Err(e) => self.error = Some(format!("filter {}: {e}", index + 1)),
        }
    }

    fn freq_limit(&self) -> f64 {
        (self.status.sample_rate.min(44100.0) * 0.5).min(22050.0) * 0.98
    }

    /// Remember that something is worth storing in “Last Settings”.
    fn touch(&mut self) {
        self.dirty_since = Some(Instant::now());
    }

    fn flash(&mut self, text: &str) {
        self.flash = text.to_string();
        self.flash_at = Some(Instant::now());
    }

    fn save_now(&mut self) {
        presets::save_last_settings(&self.player.current_state());
        self.settings.device_id = self.player.output().device_id.clone();
        self.settings.rate = self.player.output().rate;
        self.settings.buffer_ms = self.player.output().buffer_ms;
        self.settings.volume = self.player.volume();
        self.settings.knee = self.player.knee();
        write_settings(&self.settings);
        self.dirty_since = None;
        self.saved_at = Some(Instant::now());
    }

    fn use_preset(&mut self, info: &PresetInfo) {
        match self.player.apply_preset(&info.preset) {
            Ok(()) => {
                self.bands = self.player.bands();
                self.active_preset = info.preset.name.clone();
                self.error = None;
                let name = self.active_preset.clone();
                self.flash(&format!("preset “{name}”"));
                self.touch();
            }
            Err(e) => self.error = Some(e.to_string()),
        }
    }

    fn save_preset_as(&mut self, name: &str) {
        let mut p = self.player.current_state();
        p.name = name.to_string();
        match presets::save_user(&p) {
            Ok(path) => {
                self.preset_cache = presets::load_all();
                self.active_preset = name.to_string();
                self.flash(&format!("saved \"{name}\" -> {}", path.display()));
            }
            Err(e) => self.error = Some(e),
        }
    }

    // ---------------------------------------------------------------- frames --

    fn poll(&mut self, ctx: &egui::Context) {
        self.status = self.player.status();
        self.apply_meta();
        for ev in self.player.drain_events() {
            match ev {
                PlayerEvent::TrackStarted(i) => self.sel_row = Some(i),
                PlayerEvent::TrackFinished(_) | PlayerEvent::Idle => {}
                PlayerEvent::Stopped => {}
                PlayerEvent::Error(text) => self.error = Some(text),
                PlayerEvent::Notice(text) => self.flash(&text),
            }
        }
        if self.last_poll.elapsed() > Duration::from_millis(4000) {
            self.last_poll = Instant::now();
            self.preset_cache = presets::load_all();
        }
        if let Some(at) = self.flash_at {
            if at.elapsed() > Duration::from_secs(6) {
                self.flash.clear();
                self.flash_at = None;
            }
        }
        if let Some(at) = self.saved_at {
            if at.elapsed() > Duration::from_secs(3) {
                self.saved_at = None;
            }
        }
        if self
            .dirty_since
            .map(|a| a.elapsed() > Duration::from_millis(900))
            .unwrap_or(false)
        {
            self.save_now();
        }
        let every = if self.status.state == State::Playing {
            Duration::from_millis(60)
        } else {
            Duration::from_millis(250)
        };
        ctx.request_repaint_after(every);
    }

    /// `--shot`: grab one rendered frame, save it as PNG and close down.
    fn take_shot(&mut self, ctx: &egui::Context) -> bool {
        use std::sync::atomic::Ordering;
        let Some(path) = self.shot.clone() else {
            return false;
        };
        self.frames += 1;
        // A window that sits behind others is "occluded", and then the backend
        // runs the logic but paints nothing — no pixels, no screenshot.  Ask for
        // the paint explicitly; that is what a headless documentation run needs.
        ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaintWhileHidden);
        ctx.request_repaint();
        ctx.request_repaint_after(std::time::Duration::from_millis(30));
        if self.shot_done.load(Ordering::Relaxed) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return true;
        }
        if !self.shot_sent && self.frames >= 3 {
            self.shot_sent = true;
            let flag = self.shot_done.clone();
            ctx.request_screenshot(move |img| {
                match write_png(&path, &img) {
                    Ok(()) => eprintln!("screenshot written: {}", path.display()),
                    Err(e) => eprintln!("screenshot failed: {e}"),
                }
                flag.store(true, Ordering::Relaxed);
            });
        }
        true
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        let typing = ctx.memory(|m| m.focused().is_some());
        let pressed = |key: Key, cmd: bool, alt: bool, shift: bool| -> bool {
            if typing {
                return false;
            }
            ctx.input(|i| {
                i.key_pressed(key)
                    && i.modifiers.command == cmd
                    && i.modifiers.alt == alt
                    && i.modifiers.shift == shift
            })
        };
        if pressed(Key::Q, true, false, false) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        if pressed(Key::O, true, false, false) {
            self.browse = Some(Browse {
                dir: PathBuf::from(self.settings.last_dir.clone()),
            });
            return;
        }
        // Ctrl+Shift+O: everything audio in the folder you were last in.
        if pressed(Key::O, true, false, true) {
            let dir = PathBuf::from(self.settings.last_dir.clone());
            let before = self.tracks.len();
            self.add_paths(&[dir]);
            let added = self.tracks.len().saturating_sub(before);
            self.flash(&format!("{added} files from that folder added"));
            return;
        }
        // Ctrl+R: back to the factory filter.
        if pressed(Key::R, true, false, false) {
            let factory = Preset::factory();
            let name = factory.name.clone();
            if self.player.apply_preset(&factory).is_ok() {
                self.bands = self.player.bands();
                self.active_preset = name.clone();
                self.touch();
                self.flash(&format!("back to “{name}”"));
            }
            return;
        }
        // Ctrl+P: the playlist is the first thing to go when the window is small.
        if pressed(Key::P, true, false, false) {
            self.settings.show_playlist = !self.settings.show_playlist;
            self.touch();
            self.flash(if self.settings.show_playlist {
                "playlist shown"
            } else {
                "playlist hidden  (Ctrl+P brings it back)"
            });
            return;
        }
        // Ctrl+Shift+S: store the current filters as a preset.
        if pressed(Key::S, true, false, true) {
            let start = self.active_preset.clone();
            self.preset_name = Some(start);
            return;
        }
        if pressed(Key::F1, false, false, false) {
            self.show_shortcuts = !self.show_shortcuts;
            return;
        }
        if pressed(Key::Escape, false, false, false) {
            if self.browse.is_some()
                || self.preset_name.is_some()
                || self.delete_preset.is_some()
                || self.save_list.is_some()
                || self.load_list.is_some()
            {
                self.browse = None;
                self.preset_name = None;
                self.delete_preset = None;
                self.save_list = None;
                self.load_list = None;
            } else if self.show_shortcuts || self.show_about {
                self.show_shortcuts = false;
                self.show_about = false;
            } else {
                self.player.stop();
            }
            return;
        }
        if pressed(Key::Space, false, false, false) {
            self.player.toggle_play();
        } else if pressed(Key::ArrowLeft, false, false, false) {
            self.player.nudge(-SEEK_SEC);
        } else if pressed(Key::ArrowRight, false, false, false) {
            self.player.nudge(SEEK_SEC);
        } else if pressed(Key::ArrowLeft, true, false, false) {
            self.player.prev();
        } else if pressed(Key::ArrowRight, true, false, false) {
            self.player.next();
        } else if pressed(Key::ArrowUp, false, false, false) {
            self.change_volume(5.0);
        } else if pressed(Key::ArrowDown, false, false, false) {
            self.change_volume(-5.0);
        } else if pressed(Key::ArrowUp, false, true, false) {
            self.change_volume(1.0);
        } else if pressed(Key::ArrowDown, false, true, false) {
            self.change_volume(-1.0);
        } else if pressed(Key::M, false, false, false) {
            self.toggle_mute();
        } else if pressed(Key::B, false, false, false) {
            let on = !self.player.bypass();
            self.player.set_bypass(on);
            self.flash(if on {
                "filters bypassed"
            } else {
                "filters active"
            });
        } else if pressed(Key::R, false, false, false) {
            let next = match self.player.repeat() {
                Repeat::None => Repeat::All,
                Repeat::All => Repeat::One,
                Repeat::One => Repeat::None,
            };
            self.player.set_repeat(next);
            self.touch();
        } else if pressed(Key::S, false, false, false) {
            let on = !self.player.random();
            self.player.set_random(on);
            self.touch();
        } else if pressed(Key::Delete, false, false, false) {
            if let Some(row) = self.sel_row {
                self.remove_row(row);
            }
        } else if pressed(Key::Home, false, false, false) {
            self.player.seek(0.0);
        } else if pressed(Key::OpenBracket, false, false, false) {
            self.player.probe_octave(-1);
            self.touch();
        } else if pressed(Key::CloseBracket, false, false, false) {
            self.player.probe_octave(1);
            self.touch();
        } else {
            for (n, key) in (0..crate::dsp::N_BANDS).zip([
                Key::Num1,
                Key::Num2,
                Key::Num3,
                Key::Num4,
                Key::Num5,
                Key::Num6,
            ]) {
                if pressed(key, false, false, false) {
                    self.selected = n;
                }
            }
        }
    }

    fn change_volume(&mut self, db: f64) {
        self.muted = false;
        let now = self.player.volume();
        let db_now = 20.0 * (now.max(1e-6)).log10();
        self.player.set_volume_db((db_now + db).clamp(-60.0, 6.0));
        self.touch();
    }

    fn toggle_mute(&mut self) {
        if self.muted {
            let v = self.volume_before_mute;
            self.player.set_volume(v);
            self.muted = false;
        } else {
            self.volume_before_mute = self.player.volume();
            self.player.set_volume(0.0);
            self.muted = true;
        }
        self.touch();
    }

    // ------------------------------------------------------------- the look --

    fn menu_bar(&mut self, ui: &mut Ui) {
        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button("File", |ui| {
                if ui.button("Add files…      Ctrl+O").clicked() {
                    self.browse = Some(Browse {
                        dir: PathBuf::from(self.settings.last_dir.clone()),
                    });
                    ui.close();
                }
                if ui.button("Save playlist…").clicked() {
                    self.save_list = Some(self.settings.last_dir.clone());
                    ui.close();
                }
                if ui.button("Load playlist…").clicked() {
                    self.load_list = Some(self.settings.last_dir.clone());
                    ui.close();
                }
                ui.separator();
                if ui.button("Clear playlist").clicked() {
                    self.player.clear();
                    self.tracks.clear();
                    self.sel_row = None;
                    ui.close();
                }
                ui.separator();
                if ui.button("Quit           Ctrl+Q").clicked() {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });

            ui.menu_button("Playback", |ui| {
                let st = self.status.state;
                if ui
                    .button(if st == State::Playing {
                        "Pause            Space"
                    } else {
                        "Play             Space"
                    })
                    .clicked()
                {
                    self.player.toggle_play();
                    ui.close();
                }
                if ui.button("Stop             Esc").clicked() {
                    self.player.stop();
                    ui.close();
                }
                if ui.button("Previous track    Ctrl+Left").clicked() {
                    self.player.prev();
                    ui.close();
                }
                if ui.button("Next track        Ctrl+Right").clicked() {
                    self.player.next();
                    ui.close();
                }
                ui.separator();
                if ui.button("Repeat: off").clicked() {
                    self.player.set_repeat(Repeat::None);
                    self.touch();
                    ui.close();
                }
                if ui.button("Repeat: all").clicked() {
                    self.player.set_repeat(Repeat::All);
                    self.touch();
                    ui.close();
                }
                if ui.button("Repeat: one").clicked() {
                    self.player.set_repeat(Repeat::One);
                    self.touch();
                    ui.close();
                }
                ui.separator();
                let mut rnd = self.player.random();
                if ui.checkbox(&mut rnd, "Shuffle").changed() {
                    self.player.set_random(rnd);
                    self.touch();
                }
                let mut bp = self.player.bypass();
                if ui.checkbox(&mut bp, "Bypass all filters   B").changed() {
                    self.player.set_bypass(bp);
                }
            });

            ui.menu_button("Filters", |ui| {
                for i in 0..N_BANDS {
                    let mut enabled = self.bands[i].enabled;
                    let label = format!("Filter {} — {}", i + 1, self.bands[i].kind.label());
                    if ui.checkbox(&mut enabled, label).changed() {
                        let mut b = self.bands[i];
                        b.enabled = enabled;
                        self.apply_band(i, b);
                    }
                }
                ui.separator();
                if ui.button("Select filter 1    1").clicked() {
                    self.selected = 0;
                    ui.close();
                }
                if ui.button("Select filter 2    2").clicked() {
                    self.selected = 1;
                    ui.close();
                }
                if ui.button("Select filter 3    3").clicked() {
                    self.selected = 2;
                    ui.close();
                }
                ui.separator();
                if ui.button("Reset filters to factory preset").clicked() {
                    let factory = Preset::factory();
                    let name = factory.name.clone();
                    if self.player.apply_preset(&factory).is_ok() {
                        self.bands = self.player.bands();
                        self.active_preset = name.clone();
                        self.flash(&format!("back to “{name}”"));
                        self.touch();
                    }
                    ui.close();
                }
            });

            ui.menu_button("View", |ui| {
                let mut show = self.settings.show_playlist;
                if ui
                    .checkbox(&mut show, "Playlist        Ctrl+P")
                    .on_hover_text("The list on the left")
                    .changed()
                {
                    self.settings.show_playlist = show;
                    self.touch();
                }
                let mut sliders = self.settings.sliders;
                if ui
                    .checkbox(&mut sliders, "Sliders in the filters")
                    .on_hover_text("Turned off by itself when the window is narrow")
                    .changed()
                {
                    self.settings.sliders = sliders;
                    self.touch();
                }
                ui.separator();
                ui.label(
                    RichText::new(
                        "The window goes down to 520 × 400.  Drag the bar between\
playlist and curve to move it, and pull the window's edge to resize.",
                    )
                    .weak()
                    .size(11.0),
                );
            });

            ui.menu_button("Presets", |ui| {
                let cache = self.preset_cache.clone();
                let mut pick: Option<usize> = None;
                let mut del: Option<String> = None;
                for (n, info) in cache.iter().enumerate() {
                    ui.horizontal(|ui| {
                        let marker = if info.preset.name == self.active_preset {
                            "*"
                        } else {
                            " "
                        };
                        let mut text = format!("{marker} {}", info.preset.name);
                        if !info.editable {
                            text.push_str("  (read-only)");
                        }
                        if ui.button(text).clicked() {
                            pick = Some(n);
                        }
                        if info.editable && ui.button("delete").clicked() {
                            del = Some(info.preset.name.clone());
                        }
                    });
                }
                ui.separator();
                if ui.button("Save current as…").clicked() {
                    self.preset_name = Some(String::new());
                    ui.close();
                }
                if let Some(n) = pick {
                    let info = cache[n].clone();
                    self.use_preset(&info);
                    ui.close();
                }
                if let Some(name) = del {
                    self.delete_preset = Some(name);
                    ui.close();
                }
            });

            ui.menu_button("Audio", |ui| {
                let cur = self.player.output().clone();
                let cur_id = cur.device_id.clone();
                let cur_rate = cur.rate;
                let cur_buf = cur.buffer_ms;
                let devices = self.devices.clone();
                let period = self.status.buffer_ms;
                let late = self.status.blocked;
                let running = self.status.sample_rate;
                let backend = Player::backend();
                if ui.button("refresh devices").clicked() {
                    self.devices = Player::devices();
                    self.flash("device list refreshed");
                }
                ui.separator();

                let mut pick: Option<Option<String>> = None;
                ui.label("Output device");
                // Scrollable and short: a long device list used to push the rest
                // of this menu below the bottom edge of the window, and an
                // egui menu has no scrollbar of its own — the settings at the
                // bottom then existed but nobody could reach them.
                egui::ScrollArea::vertical()
                    .id_salt("device list")
                    .max_height(112.0)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for d in &devices {
                            let mark = if d.id == cur_id.clone().unwrap_or_default()
                                || (cur_id.is_none() && d.is_default)
                            {
                                "*"
                            } else {
                                " "
                            };
                            let label = format!("{mark} {}  [{} ch]", d.name, d.max_channels);
                            if ui.button(label).clicked() {
                                pick = Some(if d.is_default && cur_id.is_none() {
                                    None
                                } else {
                                    Some(d.id.clone())
                                });
                            }
                        }
                    });
                ui.separator();

                let mut rate: Option<u32> = None;
                ui.label(format!("Sample rate (currently {cur_rate} Hz)"));
                ui.horizontal(|ui| {
                    for r in crate::audio::device::OFFERED_RATES {
                        let mark = if r == cur_rate { "*" } else { " " };
                        if ui.button(format!("{mark} {r}")).clicked() {
                            rate = Some(r);
                        }
                    }
                });
                ui.separator();

                let mut buffer: Option<u32> = None;
                let name = if cur_buf == 0 {
                    format!("automatic ({} ms)", crate::audio::device::DEFAULT_BUFFER_MS)
                } else {
                    format!("{cur_buf} ms")
                };
                ui.label(format!(
                    "Audio buffer — set to {name}, card asks for {period:.0} ms"
                ))
                    .on_hover_text(
                        "One hardware period: how much audio the sound card asks for at a                          time.  Bigger survives a busy machine and costs latency; smaller                          reacts sooner to the knobs.  It takes effect the moment you click.",
                    );
                ui.horizontal_wrapped(|ui| {
                    for b in [0, 5, 10, 20, 40, 80, 160] {
                        let mark = if b == cur_buf { "*" } else { " " };
                        let label = if b == 0 {
                            format!("{mark} auto")
                        } else {
                            format!("{mark} {b} ms")
                        };
                        if ui.button(label).clicked() {
                            buffer = Some(b);
                        }
                    }
                });
                if late > 0 {
                    ui.label(
                        RichText::new(format!(
                            "{late} callbacks had to wait — 40 or 80 ms usually stops it"
                        ))
                        .color(Color32::from_rgb(250, 190, 90)),
                    );
                }
                ui.separator();
                ui.label(format!("backend: {backend}"));
                ui.label(format!("running at: {running:.0} Hz"));

                if let Some(id) = pick {
                    let mut out = self.player.output().clone();
                    out.device_id = id;
                    if let Err(e) = self.player.set_output(out) {
                        self.error = Some(e);
                    } else {
                        self.touch();
                    }
                    ui.close();
                }
                if let Some(r) = rate {
                    let mut out = self.player.output().clone();
                    out.rate = r;
                    if let Err(e) = self.player.set_output(out) {
                        self.error = Some(e);
                    } else {
                        self.touch();
                    }
                    ui.close();
                }
                if let Some(b) = buffer {
                    let mut out = self.player.output().clone();
                    out.buffer_ms = b;
                    if let Err(e) = self.player.set_output(out) {
                        self.error = Some(e);
                    } else {
                        self.touch();
                        let text = if b == 0 {
                            format!(
                                "audio buffer: automatic ({} ms)",
                                crate::audio::device::DEFAULT_BUFFER_MS
                            )
                        } else {
                            format!("audio buffer: {b} ms")
                        };
                        self.flash(&text);
                    }
                    ui.close();
                }
            });

            ui.menu_button("?", |ui| {
                if ui.button("Keyboard shortcuts    F1").clicked() {
                    self.show_shortcuts = true;
                    ui.close();
                }
                if ui.button("About").clicked() {
                    self.show_about = true;
                    ui.close();
                }
                if ui.button("Open project page").clicked() {
                    ui.ctx().open_url(egui::OpenUrl::same_tab(PROJECT_URL));
                    ui.close();
                }
            });
        });
    }

    fn transport(&mut self, ui: &mut Ui, tight: bool) {
        let st = self.status.clone();
        // Below 720 px the row is split in two by hand (the panel is told the
        // matching height in `paint`); wrapping would report one row of height.
        if tight {
            ui.horizontal(|ui| {
                self.transport_buttons(ui, &st, true);
                ui.separator();
                self.transport_seek(ui, &st);
            });
            ui.horizontal(|ui| self.transport_volume(ui, tight));
        } else {
            ui.horizontal(|ui| {
                self.transport_buttons(ui, &st, false);
                ui.separator();
                self.transport_seek(ui, &st);
                ui.separator();
                self.transport_volume(ui, tight);
            });
        }
    }

    fn transport_buttons(&mut self, ui: &mut Ui, st: &Status, tight: bool) {
        let _ = st;
        if ui
            .button(if tight { "prev" } else { "|<  prev" })
            .on_hover_text("Ctrl+Left")
            .clicked()
        {
            self.player.prev();
        }
        let playing = self.status.state == State::Playing;
        let label = match (playing, tight) {
            (true, false) => "|| pause",
            (true, true) => "pause",
            (false, false) => ">  play",
            (false, true) => "play",
        };
        if ui
            .add(egui::Button::new(RichText::new(label).strong()))
            .clicked()
        {
            self.player.toggle_play();
        }
        if ui
            .button(if tight { "stop" } else { "[ ] stop" })
            .on_hover_text("Esc")
            .clicked()
        {
            self.player.stop();
        }
        if ui
            .button(if tight { "next" } else { "next  >|" })
            .on_hover_text("Ctrl+Right")
            .clicked()
        {
            self.player.next();
        }
    }

    fn transport_seek(&mut self, ui: &mut Ui, st: &Status) {
        let mut pos = st.position;
        let dur = st.duration.max(0.0);
        let slider = ui.add_enabled(
            dur > 0.0,
            egui::Slider::new(&mut pos, 0.0..=dur.max(0.001))
                .show_value(false)
                .text(fmt_time(st.position))
                .suffix(format!(" / {}", fmt_time(dur))),
        );
        if slider.changed() {
            self.player.seek(pos);
        }
    }

    fn transport_volume(&mut self, ui: &mut Ui, tight: bool) {
        let mut db = 20.0 * (self.player.volume().max(1e-6)).log10();
        let vol = if tight {
            // A slider squeezed to 60 px cannot be set to a tenth of a dB.
            ui.add(
                egui::DragValue::new(&mut db)
                    .speed(0.5)
                    .range(-60.0..=6.0)
                    .min_decimals(1)
                    .max_decimals(1)
                    .suffix(" dB"),
            )
        } else {
            ui.add(
                egui::Slider::new(&mut db, -60.0..=6.0)
                    .text("volume")
                    .suffix(" dB")
                    .custom_formatter(|v, _| format!("{v:+.1}")),
            )
        };
        if vol.changed() {
            self.muted = false;
            self.player.set_volume_db(db);
            self.touch();
        }
        let mute_label = if self.muted { "muted" } else { "mute" };
        if ui
            .checkbox(&mut self.muted, mute_label)
            .on_hover_text("M")
            .changed()
        {
            self.toggle_mute();
        }
    }

    fn playlist(&mut self, ui: &mut Ui) {
        let mut play_row: Option<usize> = None;
        let mut move_cmd: Option<(usize, usize)> = None;
        ui.horizontal_wrapped(|ui| {
            if ui
                .button("Add…")
                .on_hover_text("Ctrl+O — or drop files anywhere")
                .clicked()
            {
                self.browse = Some(Browse {
                    dir: PathBuf::from(self.settings.last_dir.clone()),
                });
            }
            if ui.button("Remove").on_hover_text("Delete").clicked() {
                if let Some(row) = self.sel_row {
                    self.remove_row(row);
                }
            }
            if ui.button("Up").clicked() {
                if let Some(row) = self.sel_row {
                    if row > 0 {
                        move_cmd = Some((row, row - 1));
                    }
                }
            }
            if ui.button("Down").clicked() {
                if let Some(row) = self.sel_row {
                    if row + 1 < self.tracks.len() {
                        move_cmd = Some((row, row + 1));
                    }
                }
            }
        });
        // On its own line: in a narrow playlist panel the count would otherwise
        // sit directly behind the "Down" button.
        ui.label(RichText::new(format!("{} files", self.tracks.len())).weak());
        ui.separator();
        let current = self.status.index;
        let sel = self.sel_row;
        ScrollArea::vertical()
            .id_salt("playlist")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for (row, track) in self.tracks.iter().enumerate() {
                    let is_now = row as i64 == current;
                    let text = if row == 0 || (row % 50 == 0) {
                        header_row(row, track, is_now)
                    } else {
                        row_label(row, track, is_now)
                    };
                    let resp = ui
                        .selectable_value(&mut self.sel_row, Some(row), text)
                        .on_hover_text(track.path.display().to_string());
                    if resp.double_clicked() {
                        play_row = Some(row);
                    }
                }
            });
        let _ = sel;
        if let Some(row) = play_row {
            self.player.play_index(row);
        }
        if let Some((from, to)) = move_cmd {
            self.move_row(from, to);
        }
    }

    /// Biggest boost the bands ask for, computed from the GUI's own mirror and
    /// only when the bands or the output changed.  The mirrored bands are what
    /// the panels show, so the number matches the picture, and no frame spends
    /// time inside the audio thread's mutex.
    fn peak_boost(&mut self) -> f64 {
        let bypass = self.player.bypass();
        let mut sig = crate::dsp::band_signature(&self.bands, self.status.sample_rate);
        sig ^= (bypass as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        if sig != self.boost_sig {
            self.boost_sig = sig;
            self.boost = if bypass {
                0.0
            } else {
                crate::dsp::chain_peak_boost_db(&self.bands, self.status.sample_rate)
            };
        }
        self.boost
    }

    fn band_panels(&mut self, ui: &mut Ui, width: f32, height: f32) {
        let mut events: Vec<(usize, Band)> = Vec::new();
        let mut select: Option<usize> = None;
        let selected = self.selected;
        let limit = self.freq_limit().max(2000.0);
        let bands: Vec<Band> = self.bands.to_vec();
        let alt = ui.input(|i| i.modifiers.alt);
        let fine = if alt { 0.01 } else { 1.0 };
        // Six panels never fit side by side in a small window: the number of
        // columns comes from the width *and* the height left for them, the rest
        // wraps into rows below.
        let per_row = filter_columns(width, height, self.settings.sliders);
        // Narrow (no sliders, no hints) once a column gets thinner than the
        // panels can show usefully — which is what six across a 1024 px window
        // means.
        let narrow = filters_narrow(width, self.settings.sliders)
            || width / (per_row as f32) < FILTER_PANEL_MIN_PX;
        // A ComboBox measures itself against its longest entry
        // ("Bell (soften or boost a band)" = 190 px), which pushed the third
        // frame out of the window.
        let combo_w = if narrow { 72.0 } else { 100.0 };
        let mut slots: Vec<usize> = (0..N_BANDS).collect();
        while !slots.is_empty() {
            let row: Vec<usize> = slots.drain(..per_row.min(slots.len())).collect();
            let count = row.len();
            ui.columns(count, |columns| {
                for (column, i) in columns.iter_mut().zip(row) {
                    // A Frame grows to whatever its widest child wants, and a
                    // ComboBox measures itself against its longest entry.  Both
                    // would push a column past the window, so every column is
                    // capped to the width it actually got.
                    column.set_max_width(column.available_width());
                    let mut band = bands[i];
                    // A band stop has to keep its own upper edge inside the range,
                    // so its ceiling is lower than the engine's.
                    let cap = band.freq_ceiling(limit);
                    let before = band;
                    egui::Frame::group(column.style())
                        .fill(if i == selected {
                            Color32::from_rgb(40, 46, 58)
                        } else {
                            Color32::from_rgb(26, 28, 34)
                        })
                        .inner_margin(if narrow { 6.0 } else { 8.0 })
                        .show(column, |ui| {
                            ui.horizontal(|ui| {
                                if ui
                                    .add(egui::Label::new(
                                        RichText::new(format!("Filter {}", i + 1))
                                            .strong()
                                            .color(band_color(i)),
                                    ))
                                    .clicked()
                                {
                                    select = Some(i);
                                }
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.checkbox(&mut band.enabled, "")
                                            .on_hover_text("filter on/off");
                                    },
                                );
                            });
                            ui.separator();

                            let kind0 = band.kind;
                            egui::ComboBox::from_id_salt(("kind", i))
                                .width(combo_w)
                                .selected_text(kind0.label())
                                .show_ui(ui, |ui| {
                                    // Short names in the list: the button
                                    // measures itself against its widest entry,
                                    // and "High shelf (treble up/down)" is wider
                                    // than the whole panel in a small window.
                                    for k in FilterKind::ALL {
                                        let on = ui.selectable_value(&mut band.kind, k, k.label());
                                        on.on_hover_text(k.hint());
                                    }
                                });

                            ui.horizontal_wrapped(|ui| {
                                ui.label("freq");
                                let mut field = egui::DragValue::new(&mut band.freq)
                                    .speed(fine)
                                    .range(1.0..=cap);
                                if narrow {
                                    // Six panels across a small screen: "Hz" and a
                                    // second decimal cost a whole row, and a row is
                                    // height the screen does not have.
                                    field = field.min_decimals(1).max_decimals(1);
                                } else {
                                    field = field.suffix(" Hz").min_decimals(2).max_decimals(2);
                                }
                                ui.add(field)
                                    .on_hover_text("drag, or type a value\nhold Alt for 0.01 Hz steps");
                                if !narrow {
                                    octave_buttons(ui, &mut band, cap);
                                }
                            });
                            if !narrow {
                                ui.add(
                                    egui::Slider::new(&mut band.freq, 20.0..=cap)
                                        .logarithmic(true)
                                        .show_value(false),
                                );
                            }

                            let bw = band.bandwidth_hz();
                            let width_hint = if bw.is_finite() && bw > 0.0 {
                                format!("width ≈ {}", fmt_hz(bw))
                            } else {
                                "width".to_string()
                            };
                            if narrow {
                                // Octaves and Q (or the width of a band stop) share
                                // one row: as six panels across, every row is height
                                // the small screen does not have.  Where even that
                                // row does not fit, the octaves go below their own
                                // line rather than orphaning the label.
                                let shared = width / (per_row as f32) >= 160.0;
                                if !shared {
                                    ui.horizontal(|ui| octave_buttons(ui, &mut band, cap));
                                }
                                ui.horizontal_wrapped(|ui| {
                                    if shared {
                                        octave_buttons(ui, &mut band, cap);
                                    }
                                    if band.uses_bw() {
                                        ui.add(
                                            egui::DragValue::new(&mut band.bw_oct)
                                                .speed(0.01)
                                                .range(0.25..=1.5)
                                                .min_decimals(2)
                                                .max_decimals(3)
                                                .suffix(" oct"),
                                        )
                                        .on_hover_text(
                                            "width in octaves between the two −3 dB points\n0.5 is the TMNMT default",
                                        );
                                    } else {
                                        ui.label("Q");
                                        ui.add(
                                            egui::DragValue::new(&mut band.q)
                                                .speed(0.05)
                                                .range(0.05..=200.0)
                                                .min_decimals(2)
                                                .max_decimals(3),
                                        );
                                    }
                                });
                            } else if band.uses_bw() {
                                // The TMNMT band stop is centre frequency plus
                                // bandwidth in octaves, and nothing else: the two
                                // -3 dB points follow from those numbers, and the
                                // two biquads are chosen by the design.
                                let (lo, hi) =
                                    crate::dsp::biquad::bandstop_edges(band.freq, band.bw_oct);
                                ui.horizontal(|ui| {
                                    ui.label("band");
                                    ui.add(
                                        egui::DragValue::new(&mut band.bw_oct)
                                            .speed(0.01)
                                            .range(0.25..=1.5)
                                            .min_decimals(2)
                                            .max_decimals(3)
                                            .suffix(" oct"),
                                    )
                                    .on_hover_text(
                                        "width in octaves between the two −3 dB points\n0.5 is the TMNMT default",
                                    );
                                    if !narrow {
                                        ui.label(
                                            RichText::new(format!(
                                                "−3 dB at {} / {}",
                                                fmt_hz(lo),
                                                fmt_hz(hi)
                                            ))
                                            .weak()
                                            .size(11.0),
                                        );
                                    }
                                });
                                if !narrow {
                                    ui.add(
                                        egui::Slider::new(&mut band.bw_oct, 0.25..=1.5)
                                            .show_value(false),
                                    );
                                }
                            } else {
                                ui.horizontal(|ui| {
                                    ui.label("Q");
                                    ui.add(
                                        egui::DragValue::new(&mut band.q)
                                            .speed(0.05)
                                            .range(0.05..=200.0)
                                            .min_decimals(2)
                                            .max_decimals(3),
                                    );
                                    if !narrow {
                                        ui.label(RichText::new(&width_hint).weak().size(11.0));
                                    }
                                });
                                if !narrow {
                                    ui.add(egui::Slider::new(&mut band.q, 0.05..=48.0));
                                }
                            }

                            if !band.uses_bw() {
                                ui.horizontal_wrapped(|ui| {
                                    ui.label("order");
                                    egui::ComboBox::from_id_salt(("order", i))
                                        .width(combo_w)
                                        .selected_text(format!("{}x", band.order))
                                        .show_ui(ui, |ui| {
                                            for o in 1..=MAX_ORDER {
                                                ui.selectable_value(
                                                    &mut band.order,
                                                    o,
                                                    format!("{o}x"),
                                                );
                                            }
                                        });
                                });
                            }
                            let hint = match band.kind {
                                FilterKind::Notch => "notch: order sets the depth",
                                FilterKind::BandStop => {
                                    "band stop: full depth, two biquads, fixed 4th order"
                                }
                                FilterKind::Bell => "bell: gain sets the level, order the width",
                                FilterKind::LowShelf => "shelf: gain tilts everything below",
                                FilterKind::HighShelf => "shelf: gain tilts everything above",
                                FilterKind::LowCut => "low cut: rolls off below this freq",
                                FilterKind::HighCut => "high cut: rolls off above this freq",
                            };
                            if !narrow {
                                ui.label(RichText::new(hint).weak().size(11.0));
                            }

                            // A shape without a gain parameter does not get the
                            // row at all.  A dead slider that cannot be moved is
                            // height the window does not have on a small screen.
                            if band.uses_gain() {
                                if narrow {
                                    // A slider this thin cannot be set to a tenth of a
                                    // dB, so the number takes over.
                                    ui.horizontal_wrapped(|ui| {
                                        ui.label("gain");
                                        ui.add(
                                            egui::DragValue::new(&mut band.gain_db)
                                                .speed(0.5)
                                                .range(-48.0..=48.0)
                                                .suffix(" dB"),
                                        );
                                    });
                                } else {
                                    ui.add(
                                        egui::Slider::new(&mut band.gain_db, -48.0..=48.0)
                                            .text("gain")
                                            .suffix(" dB")
                                            .show_value(false),
                                    );
                                }
                            }
                        });
                    if band != before {
                        events.push((i, band));
                    }
                }
            });
        }
        let boost = self.peak_boost();
        if boost > 6.0 {
            ui.label(
                RichText::new(format!(
                    "the filters ask for +{boost:.1} dB: peaks will be folded by the level stage — that is the crackling sound.  Take the gain back or use the cuts."
                ))
                .weak()
                .color(Color32::from_rgb(240, 190, 110)),
            );
        }
        for (i, band) in events {
            self.apply_band(i, band);
        }
        if let Some(i) = select {
            self.selected = i;
        }
    }

    fn probe_panel(&mut self, ui: &mut Ui, width: f32, room: f32) {
        let mut probe = self.player.probe();
        let before = probe;
        let mut copy_to_filter = false;
        // Width handed in, not asked for: a group frame adds its own margin on
        // top of whatever its content wants, and a slider stretches to the range
        // it is given — inside a scroll area that does not shrink horizontally
        // that makes the frame wider than the window and its background hangs
        // past the right edge.
        let tight = width < 640.0;
        ui.set_max_width(width);
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(if tight {
                    "Probe tone"
                } else {
                    "Probe tone — find the frequency that bothers you"
                })
                .strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .button("Copy to filter")
                        .on_hover_text("Sets the selected filter to this frequency and turns it on")
                        .clicked()
                    {
                        copy_to_filter = true;
                    }
                });
            });
            let limit = self.player.probe_limit();
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut probe.enabled, "on").on_hover_text(
                    "independent of the player: the tone works while the music is stopped, paused or playing, and it runs past all six filters",
                );
                let alt = ui.input(|i| i.modifiers.alt);
                let fine = if alt { 0.01 } else { 1.0 };
                ui.add(
                    egui::DragValue::new(&mut probe.freq)
                        .speed(fine)
                        .suffix(" Hz")
                        .min_decimals(2)
                        .max_decimals(2)
                        .range(1.0..=limit),
                )
                .on_hover_text(format!(
                    "up to {:.0} Hz at this output rate: higher than that, the sound card would turn the tone into a different one",
                    limit
                ));
                // Sliders take `spacing.slider_width` when they are not asked for
                // a size, so that is the number to set: the row has to stay
                // inside the panel.
                if !tight {
                    ui.spacing_mut().slider_width = (width * 0.34).clamp(120.0, 360.0);
                    ui.add(
                        egui::Slider::new(&mut probe.freq, 20.0..=limit).logarithmic(true),
                    );
                }
                ui.spacing_mut().slider_width = (width * 0.30).clamp(90.0, 260.0);
                ui.add(
                    egui::Slider::new(&mut probe.level_db, -60.0..=0.0)
                        .text("level")
                        .suffix(" dBFS"),
                );
            });
            // Own row: the octave buttons plus the range they cover.  A row of
            // five widgets is wider than a narrow window is tall.
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("octaves").weak().size(11.0));
                // Whole octaves, always relative to the frequency the tone has
                // right now — the quick way to walk a hum up and down its harmonics.
                for oct in [-1, 1] {
                    let next = crate::dsp::pump::octave(probe.freq.max(1.0), oct, limit);
                    if ui
                        .button(if oct < 0 { "− octave" } else { "+ octave" })
                        .on_hover_text(format!(
                            "one octave {} → {} Hz",
                            if oct < 0 { "down" } else { "up" },
                            next.round()
                        ))
                        .clicked()
                    {
                        probe.freq = next;
                    }
                }
            });
            if probe.enabled {
                ui.label(
                    RichText::new(format!(
                        "{} Hz = {} octaves of {} … {} Hz",
                        plot::fmt_freq(probe.freq),
                        3,
                        plot::fmt_freq(crate::dsp::pump::octave(probe.freq, -3, limit)),
                        plot::fmt_freq(crate::dsp::pump::octave(probe.freq, 3, limit)),
                    ))
                    .weak()
                    .size(11.0),
                );
            } else {
                ui.label(
                    RichText::new("the probe is off — press \"on\" to hear it, also with nothing playing")
                        .weak()
                        .size(11.0),
                );
            }
            if probe.enabled && probe.level_db <= crate::dsp::pump::MIN_LEVEL_DB {
                // A level of "silence" would make the tone inaudible.
                probe.level_db = -18.0;
            }
            // The explanation is three lines of text.  A short window spends that
            // height better on the filters, and the same words are in the Help
            // window.
            if room >= 620.0 {
                ui.label(
                    RichText::new(
                        "Turn it on and sweep: the tone gets loudest where your notch has to sit. Then copy it into a filter and raise the order until it disappears.  The tone is mixed in *after* the filters, so its level is exactly the dBFS you set, a notch can never swallow the tone you are measuring, and it keeps playing while the music is stopped.",
                    )
                    .weak()
                    .size(11.0),
                );
            }
        });
        if probe != before {
            self.player.set_probe(probe);
            self.touch();
        }
        if copy_to_filter {
            let mut b = self.bands[self.selected];
            b.freq = self.player.probe().freq;
            b.enabled = true;
            self.apply_band(self.selected, b);
            let f = plot::fmt_freq(b.freq);
            self.flash(&format!("filter {} -> {}", self.selected + 1, f));
        }
    }

    fn status_bar(&mut self, ui: &mut Ui, tight: bool) {
        let st = self.status.clone();
        if tight {
            ui.horizontal(|ui| {
                self.status_facts(ui, &st, tight);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    self.status_message(ui, true);
                });
            });
            ui.horizontal(|ui| self.status_meter(ui, &st, tight));
        } else {
            ui.horizontal(|ui| {
                self.status_facts(ui, &st, tight);
                ui.separator();
                self.status_meter(ui, &st, tight);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    self.status_message(ui, false);
                });
            });
        }
    }

    fn status_facts(&self, ui: &mut Ui, st: &Status, tight: bool) {
        let state = match st.state {
            State::Playing => "playing",
            State::Paused => "paused",
            State::Stopped => "stopped",
        };
        ui.label(format!(
            "{state}  ·  {} / {}",
            if st.index >= 0 {
                (st.index + 1).to_string()
            } else {
                "\u{2013}".into()
            },
            self.tracks.len()
        ));
        if !tight {
            ui.label(format!("{} Hz", st.sample_rate.max(0.0) as u32));
        }
        ui.label(truncate(&st.device, if tight { 12 } else { 34 }));
        if st.decoding {
            ui.label(RichText::new("decoding…").weak());
        }
    }

    fn status_meter(&self, ui: &mut Ui, st: &Status, tight: bool) {
        ui.label(format!(
            "buffer {:.0} ms",
            self.player.fill_seconds() * 1000.0
        ))
        .on_hover_text(
            "Audio that is decoded and waiting.  The feeder thread keeps this ring full, so \
             the sound card never has to wait for the decoder.",
        );
        if !tight && st.buffer_ms > 0.0 {
            ui.label(format!("period {:.0} ms", st.buffer_ms))
                .on_hover_text(
                    "One hardware period: what the sound card asks for in one callback.  Bigger \
                 survives a busy machine, smaller reacts sooner to the knobs.  Set it in the \
                 Audio menu.",
                );
        }
        if st.underruns > 0 {
            ui.label(
                RichText::new(format!("{} dropouts", st.underruns))
                    .color(Color32::from_rgb(250, 190, 90)),
            )
            .on_hover_text(
                "The callback asked for frames the ring no longer had: the decoder was too \
                 slow, or a track change emptied it while playing.",
            );
        }
        if st.blocked > 0 {
            ui.label(
                RichText::new(format!("{} late", st.blocked))
                    .color(Color32::from_rgb(250, 190, 90)),
            )
            .on_hover_text(
                "Callbacks that found the filters locked by the interface and had to wait \
                 for them.  A few are normal; a growing number while audio stutters means \
                 the machine is too busy for the current period — pick 40 or 80 ms under \
                 Audio ▸ Audio buffer.",
            );
        }
        plot::level_bar(
            ui,
            if tight { 90.0 } else { 140.0 },
            12.0,
            st.level.peak,
            st.level.rms,
        );
    }

    fn status_message(&self, ui: &mut Ui, tight: bool) {
        if let Some(e) = &self.error {
            ui.label(
                RichText::new(truncate(e, if tight { 30 } else { 90 }))
                    .color(Color32::from_rgb(255, 110, 110)),
            );
        } else if self.saved_at.is_some() {
            ui.label(RichText::new("settings stored").weak());
        } else if !self.flash.is_empty() {
            ui.label(RichText::new(&self.flash).weak());
        } else if tight || ui.available_width() < 340.0 {
            ui.label(RichText::new("F1 help").weak());
        } else {
            ui.label(
                RichText::new("<- / ->  5 s · Space plays · Alt = fine steps · F1 help").weak(),
            );
        }
    }

    // ------------------------------------------------------------- dialogs --

    fn dialogs(&mut self, ctx: &egui::Context) {
        if self.show_shortcuts {
            let mut open = true;
            Window::new("Keyboard shortcuts")
                .open(&mut open)
                .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
                .show(ctx, |ui| {
                    ui.set_width(430.0);
                    for (key, what) in SHORTCUTS {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(*key).monospace().strong());
                            ui.label(*what);
                        });
                    }
                    ui.separator();
                    ui.label(
                        "The curve follows the mouse wheel: normal 1 Hz, Shift a sixth of an \
                         octave, Alt 0.01 Hz.  Drag a coloured dot to move a filter.",
                    );
                });
            self.show_shortcuts = open;
        }

        if self.show_about {
            let mut open = true;
            Window::new("About")
                .open(&mut open)
                .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
                .show(ctx, |ui| {
                    ui.set_width(430.0);
                    ui.label(RichText::new(format!("Notched Music Player {}", VERSION)).heading());
                    ui.label(
                        "Six tunable filters in series — notch, bell, shelf, cut, and a \
                         fourth-order band stop for TMNMT — plus a probe tone that runs past all \
                         of them: made for tinnitus retraining, where the music is kept natural \
                         but one frequency is taken out.",
                    );
                    ui.separator();
                    ui.label(format!("backend: {}", Player::backend()));
                    ui.label("Audio: cpal/ALSA · decoding: symphonia (MP3, AAC, FLAC, Ogg, WAV) · interface: egui");
                    ui.label("Licence: Apache-2.0");
                    if ui.button("Project page (documentation in English)").clicked() {
                        ui.ctx().open_url(egui::OpenUrl::same_tab(PROJECT_URL));
                    }
                });
            self.show_about = open;
        }

        if let Some(browse) = &mut self.browse {
            let mut close = false;
            let mut add: Vec<PathBuf> = Vec::new();
            let mut open_dir: Option<PathBuf> = None;
            let mut all_here = false;
            let mut path_text_changed = false;
            let screen = ctx.input(|i| i.viewport_rect());
            // A dialog taller than the screen cannot be closed on a small display,
            // and its listing needs a height of its own for the same reason.
            let list_w = 540.0f32.min(screen.width() - 60.0);
            let win_h = (screen.height() - 90.0).clamp(260.0, 520.0);
            Window::new("Add audio")
                .open(&mut { true })
                .default_size(vec2(list_w + 24.0, win_h))
                .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
                .show(ctx, |ui| {
                    ui.set_width(list_w);
                    let mut text = browse.dir.display().to_string();
                    ui.horizontal(|ui| {
                        ui.label("folder");
                        let r = ui.add(TextEdit::singleline(&mut text).desired_width(400.0));
                        if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                            path_text_changed = true;
                        }
                        if ui.button("go").clicked() {
                            path_text_changed = true;
                        }
                    });
                    if path_text_changed {
                        let p = expand_tilde(text.trim());
                        if p.is_dir() {
                            open_dir = Some(p);
                        } else {
                            open_dir = p.parent().map(|d| d.to_path_buf());
                        }
                    }
                    let dir = browse.dir.clone();
                    if ui.button("..  parent folder").clicked() {
                        if let Some(p) = dir.parent() {
                            open_dir = Some(p.to_path_buf());
                        }
                    }
                    ui.separator();
                    ScrollArea::vertical()
                        .id_salt("browse")
                        .max_height((win_h - 150.0).max(90.0))
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            if let Ok(rd) = std::fs::read_dir(&dir) {
                                let mut entries: Vec<PathBuf> =
                                    rd.flatten().map(|e| e.path()).collect();
                                entries.sort();
                                for e in &entries {
                                    if e.is_dir() {
                                        if ui
                                            .selectable_label(false, format!("{}/", file_name(e)))
                                            .clicked()
                                        {
                                            open_dir = Some(e.clone());
                                        }
                                    } else if crate::decode::is_supported(e)
                                        && ui.selectable_label(false, file_name(e)).clicked()
                                    {
                                        add.push(e.clone());
                                    }
                                }
                            } else {
                                ui.label("cannot read this folder");
                            }
                        });
                    ui.separator();
                    ui.horizontal(|ui| {
                        if ui.button("Add all audio in this folder").clicked() {
                            all_here = true;
                        }
                        if ui.button("Add selection").clicked() {
                            close = !add.is_empty();
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button("Close").clicked() {
                                close = true;
                            }
                        });
                    });
                });
            if let Some(d) = open_dir {
                self.settings.last_dir = d.display().to_string();
                if let Some(b) = &mut self.browse {
                    b.dir = d;
                }
            }
            if !add.is_empty() {
                self.add_paths(&add);
            }
            if all_here {
                let dir = self.browse.as_ref().map(|b| b.dir.clone());
                if let Some(d) = dir {
                    self.add_paths(&[d]);
                }
            }
            if close {
                self.browse = None;
            }
        }

        if let Some(name) = self.preset_name.clone() {
            let mut name = name;
            let mut save = false;
            let mut cancel = false;
            Window::new("Save preset")
                .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
                .show(ctx, |ui| {
                    ui.set_width(360.0);
                    ui.label("Name of the new preset");
                    ui.add(TextEdit::singleline(&mut name).desired_width(320.0));
                    ui.label(RichText::new("It is written to the user preset folder and appears in the Presets menu.").weak().size(11.0));
                    ui.separator();
                    ui.horizontal(|ui| {
                        if ui.button("Save").clicked() {
                            save = true;
                        }
                        if ui.button("Cancel").clicked() {
                            cancel = true;
                        }
                    });
                });
            if save {
                if !name.trim().is_empty() {
                    self.save_preset_as(name.trim());
                }
                self.preset_name = None;
            } else if cancel {
                self.preset_name = None;
            } else {
                self.preset_name = Some(name);
            }
        }

        if let Some(name) = self.delete_preset.clone() {
            let mut yes = false;
            let mut no = false;
            Window::new("Delete preset")
                .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
                .show(ctx, |ui| {
                    ui.set_width(360.0);
                    ui.label(format!("Delete “{name}” from the user presets?"));
                    ui.separator();
                    ui.horizontal(|ui| {
                        if ui.button("Delete").clicked() {
                            yes = true;
                        }
                        if ui.button("Keep it").clicked() {
                            no = true;
                        }
                    });
                });
            if yes {
                match presets::delete_user(&name) {
                    Ok(true) => {
                        self.flash(&format!("deleted “{name}”"));
                        self.preset_cache = presets::load_all();
                    }
                    Ok(false) => self.error = Some(format!("“{name}” is a built-in preset")),
                    Err(e) => self.error = Some(e),
                }
            }
            let _ = no;
            self.delete_preset = None;
        }

        if let Some(dir) = self.save_list.clone() {
            let mut text = dir;
            let mut go = false;
            Window::new("Save playlist")
                .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
                .show(ctx, |ui| {
                    ui.set_width(460.0);
                    ui.label("Write the list of file names (one per line) to:");
                    ui.add(TextEdit::singleline(&mut text).desired_width(420.0));
                    ui.horizontal(|ui| {
                        if ui.button("Save").clicked() {
                            go = true;
                        }
                        if ui.button("Cancel").clicked() {
                            self.save_list = None;
                        }
                    });
                });
            if go {
                let path = expand_tilde(text.trim());
                let tracks = self.player.tracks().to_vec();
                match save_playlist(&path, &tracks) {
                    Ok(()) => self.flash(&format!("playlist written to {}", path.display())),
                    Err(e) => self.error = Some(e),
                }
                self.save_list = None;
            }
        }

        if let Some(dir) = self.load_list.clone() {
            let mut text = dir;
            let mut go = false;
            Window::new("Load playlist")
                .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
                .show(ctx, |ui| {
                    ui.set_width(460.0);
                    ui.label("Read file names from:");
                    ui.add(TextEdit::singleline(&mut text).desired_width(420.0));
                    ui.horizontal(|ui| {
                        if ui.button("Load").clicked() {
                            go = true;
                        }
                        if ui.button("Cancel").clicked() {
                            self.load_list = None;
                        }
                    });
                });
            if go {
                let path = expand_tilde(text.trim());
                let files = load_playlist(&path);
                if files.is_empty() {
                    self.error = Some(format!("nothing found in {}", path.display()));
                } else {
                    self.player.clear();
                    self.add_paths(&files);
                }
                self.load_list = None;
            }
        }
    }
}

const SHORTCUTS: &[(&str, &str)] = &[
    ("Space", "play / pause"),
    ("Esc", "stop (or close a dialog)"),
    ("<- / ->", "5 s back / forward"),
    ("Ctrl+<- / Ctrl+->", "previous / next track"),
    ("Home", "back to the start of the track"),
    ("Up / Down", "volume ±5 dB"),
    ("Alt+Up / Alt+Down", "volume ±1 dB"),
    ("M", "mute"),
    ("B", "bypass all filters"),
    ("R", "repeat: off / all / one"),
    ("S", "shuffle"),
    ("1 … 6", "select filter"),
    ("[ / ]", "probe tone one octave down / up"),
    ("Delete", "remove the selected playlist row"),
    ("Ctrl+O", "add files"),
    ("Ctrl+Q", "quit"),
    ("Ctrl+Shift+O", "add the whole last folder"),
    ("Ctrl+R", "filters back to the factory preset"),
    ("Ctrl+Shift+S", "save the filters as a preset"),
    ("Ctrl+P", "show / hide the playlist"),
    ("F1", "this list"),
];

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| path.display().to_string())
}

fn expand_tilde(text: &str) -> PathBuf {
    if let Some(rest) = text.strip_prefix("~/")
        && let Ok(home) = std::env::var("HOME")
    {
        return PathBuf::from(home).join(rest);
    }
    PathBuf::from(text)
}

fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        let mut s: String = text.chars().take(max.saturating_sub(1)).collect();
        s.push('…');
        s
    }
}

fn fmt_hz(v: f64) -> String {
    if v >= 1000.0 {
        format!("{:.2} kHz", v / 1000.0)
    } else {
        format!("{:.0} Hz", v)
    }
}

/// Seconds as `m:ss`.
pub fn fmt_time(seconds: f64) -> String {
    if !seconds.is_finite() || seconds <= 0.0 {
        return "0:00".into();
    }
    let total = seconds.round() as i64;
    format!("{}/{:02}", total / 60, total % 60)
}

fn header_row(row: usize, track: &Track, now: bool) -> RichText {
    let base = row_label(row, track, now);
    let _ = base;
    RichText::new(format!(
        "{:>3}  {}   {} — {}   [{}]",
        row + 1,
        if now { ">" } else { " " },
        track.title,
        track.artist.clone().unwrap_or_else(|| "—".into()),
        fmt_time(track.duration)
    ))
}

fn row_label(row: usize, track: &Track, now: bool) -> RichText {
    RichText::new(format!(
        "{:>3}  {}   {}   [{}]",
        row + 1,
        if now { ">" } else { " " },
        track.title,
        fmt_time(track.duration)
    ))
    .color(if now {
        Color32::from_rgb(255, 210, 120)
    } else {
        Color32::from_gray(210)
    })
}

// ------------------------------------------------------------- frame loop --

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // `poll` first: it is what asks egui for the next frame, and the
        // screenshot mode needs frames to keep coming.
        self.poll(ctx);
        self.shortcuts(ctx);

        // Files (or folders) dropped onto the window.
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .filter(|p| !p.as_os_str().is_empty())
                .collect()
        });
        if !dropped.is_empty() {
            self.add_paths(&dropped);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.paint(ui);
    }

    fn save(&mut self, _storage: &mut dyn eframe::Storage) {
        self.save_now();
    }
}

impl App {
    /// Everything the window contains.  This is deliberately separate from
    /// `eframe::App::ui`: a test can lay the whole thing out at any size without a
    /// display, which is how the minimum window size stays honest.
    pub fn paint(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();

        // `--shot` asks for the picture from inside the pass: the command has to
        // leave this frame in the viewport output of the very pass that painted.
        self.take_shot(&ctx);

        // A panel sizes itself to whatever its content *wants*, and a row of
        // buttons wants more than a narrow window has: it then grows past the right
        // edge and is cut off there.  So every panel and scroll area below is told
        // the width it is allowed to lay out in.
        let win_w = ui.max_rect().width().max(200.0);

        // A top or bottom panel is one `interact_size` tall and does not grow to
        // fit its content, so the height has to be stated: below these widths the
        // transport and the status line are split into two rows, and without the
        // right height the second row is clipped away and simply vanishes.
        let frame = egui::Frame::side_top_panel(ui.style());
        let one_row = ui.style().spacing.interact_size.y + frame.total_margin().sum().y + 2.0;
        let two_rows = 2.0 * one_row + ui.spacing().item_spacing.y;
        let transport_tight = win_w < 720.0;
        let status_tight = win_w < 760.0;

        egui::Panel::top("menubar").show(ui, |ui| self.menu_bar(ui));
        egui::Panel::top("transport")
            .default_size(if transport_tight { two_rows } else { one_row })
            .show(ui, |ui| self.transport(ui, transport_tight));
        egui::Panel::bottom("status")
            .default_size(if status_tight { two_rows } else { one_row })
            .show(ui, |ui| self.status_bar(ui, status_tight));
        let mut left_edge = 0.0;
        if self.settings.show_playlist {
            // The playlist may never eat the window: its width is capped against
            // whatever the viewport is right now, so shrinking the window shrinks
            // the panel with it.
            let wide = ui.available_width();
            let cap = (wide * 0.42).clamp(140.0, 520.0);
            let resp = egui::Panel::left("playlist")
                .resizable(true)
                .default_size((wide * 0.28).clamp(140.0, 370.0))
                .min_size(140.0)
                .max_size(cap)
                .show(ui, |ui| self.playlist(ui));
            left_edge = resp.response.rect.max.x;
        }
        // The central panel carries 8 px of frame margin on each side.  Both
        // have to come off the width, otherwise their frames are laid out wider
        // than the window and their right edge — including the text in it — is
        // cut away.
        let central_w = (win_w - left_edge - 16.0).max(200.0);
        egui::CentralPanel::default().show(ui, |ui| {
            ui.set_max_width(central_w);
            let sr = self.status.sample_rate.max(8000.0);
            let probe = self.player.probe();
            let selected = self.selected;
            let bands = self.bands;
            let mut change: Option<(usize, f64, f64)> = None;
            let mut pick: Option<usize> = None;
            let room = ui.available_height();
            let width = (central_w - 8.0).max(200.0);
            // The curve takes what the filters do not need instead of a fixed
            // share: a taller window means a taller curve, and no empty band is
            // left under the panels.  What the filter area needs is known from
            // the frame before — measuring it first would mean drawing it first,
            // and one frame of lag is not visible.
            let share = if room < TALL_ENOUGH_FOR_TWO_ROWS + 60.0 {
                0.40
            } else {
                0.5
            };
            let height = if self.filter_h > 0.0 {
                (room - self.filter_h - 14.0).clamp(70.0, room * 0.78)
            } else {
                (room * share).clamp(70.0, 460.0)
            };
            plot::show(
                ui,
                vec2(width, height),
                sr,
                &bands,
                &mut self.curves,
                if probe.enabled {
                    Some(probe.freq)
                } else {
                    None
                },
                selected,
                &mut self.drag,
                &mut |i, f, g| change = Some((i, f, g)),
                &mut |i| pick = Some(i),
            );
            if let Some((i, f, g)) = change {
                let mut b = self.bands[i];
                b.freq = f;
                b.gain_db = g;
                self.apply_band(i, b);
            }
            if let Some(i) = pick {
                self.selected = i;
            }
            ui.separator();
            // The filters and the probe have to stay reachable in a short
            // window, so they live in their own scroll area.
            // Minus the scrollbar, so the narrow/wide decision is made against
            // the width the columns really get, and that number is what the
            // panels and sliders inside are sized from.  They have to be sized
            // from a number and not from `available_width()`: an area that does
            // not shrink horizontally becomes as wide as its widest row, and a
            // group frame adds its own margin on top of what its content wants,
            // so a slider that stretches to the range it is given pushes the
            // frame — and with it the group background — past the right edge.
            let inner_w = central_w - 14.0;
            let mut content_h = 0.0;
            ScrollArea::vertical()
                .id_salt("filters")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    // Room of the whole area, not what is left under the
                    // curve: the number of columns must not depend on how the
                    // curve was sized, or the two feed back into each other and
                    // the layout flips between frames.
                    self.band_panels(ui, inner_w, room);
                    ui.separator();
                    self.probe_panel(ui, inner_w, room);
                    // What the content of this area is, not what it was given:
                    // the next frame hands the rest of the window to the curve.
                    content_h = ui.min_rect().height();
                });
            self.filter_h = content_h.max(90.0);
        });
        self.dialogs(&ctx);
    }
}

// ------------------------------------------------------------------- entry --

/// Save one rendered [`egui::ColorImage`] as a PNG (used by `--shot`).
pub fn write_png(path: &Path, img: &egui::ColorImage) -> std::io::Result<()> {
    let [w, h] = img.size;
    let mut bytes = Vec::with_capacity(w * h * 4);
    for p in &img.pixels {
        let [r, g, b, a] = p.to_normalized_gamma_f32();
        bytes.push((r * 255.0) as u8);
        bytes.push((g * 255.0) as u8);
        bytes.push((b * 255.0) as u8);
        bytes.push((a * 255.0) as u8);
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let file = std::fs::File::create(path)?;
    let mut encoder = png::Encoder::new(file, w as u32, h as u32);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()?
        .write_image_data(&bytes)
        .map_err(std::io::Error::other)
}

pub fn run(
    paths: Vec<PathBuf>,
    preset: Option<String>,
    output: Output,
    no_sound: bool,
    shot: Option<PathBuf>,
    size: Option<[f32; 2]>,
) -> ExitCode {
    let settings = load_settings();
    let size = size.unwrap_or([
        settings.window[0].clamp(MIN_WINDOW[0], 4000.0),
        settings.window[1].clamp(MIN_WINDOW[1], 2200.0),
    ]);
    let mut builder = egui::ViewportBuilder::default()
        .with_inner_size(size)
        .with_min_inner_size(MIN_WINDOW)
        .with_title("Notched Music");
    if shot.is_some() {
        // A compositor stops painting windows that sit behind others, and then
        // there would be no pixels to grab.  On top means we always get a frame.
        builder = builder.with_always_on_top();
    }
    let options = eframe::NativeOptions {
        viewport: builder,
        ..Default::default()
    };
    let creator = Box::new(move |_cc: &CreationContext| {
        Ok(Box::new(App::new(paths, preset, output, no_sound, shot)) as Box<dyn eframe::App>)
    });
    match eframe::run_native("Notched Music", options, creator) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("notched-music: the window could not start: {e}");
            eprintln!(
                "(on a machine without audio try --no-sound, without a display it cannot run)"
            );
            ExitCode::FAILURE
        }
    }
}
