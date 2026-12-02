// SPDX-License-Identifier: Apache-2.0
//! Presets: what the `presets/` folder contains, how it is written, and what
//! "Last Settings" means.
//!
//! The JSON layout is deliberately the same as the one the older Python version
//! used, so an existing `presets/` folder can be dropped next to the binary and
//! is read as it is:
//!
//! ```text
//! { "schema": 1, "name": "Notched Music",
//!   "bands": [ { "kind": "notch", "freq": 4000.0, "q": 2.8,
//!                "gain_db": 0.0, "order": 1, "enabled": true }, … ],
//!   "volume": 1.0, "knee": 0.92, "probe": {…}, "repeat": "none",
//!   "comment": "…", "created": "2026-11-28 17:40:02" }
//! ```
//!
//! Two places are searched, user first: `~/.config/notchedmusic/presets` and a
//! `presets/` folder next to the executable (that is what the AppImage ships).
//! `NM_PRESET_PATH` (colon separated) overrides both, which the tests use.

use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::dsp::pump::ProbeSettings;
use crate::dsp::{Band, FilterKind, N_BANDS};

/// Layout version of the JSON files.
pub const SCHEMA: u32 = 1;
/// Name of the factory preset that the first start selects.
pub const DEFAULT_PRESET_NAME: &str = "Notched Music";
/// Name of the built-in starting point for the TMNMT measurement.
pub const TMNMT_PRESET_NAME: &str = "TMNMT band stop";
/// Name of the automatically remembered state.
pub const LAST_SETTINGS_NAME: &str = "Last Settings";
/// Frequency of the factory notch.
pub const DEFAULT_NOTCH_FREQ: f64 = 4000.0;
/// Q of the factory notch — about half an octave, the range most people with
/// tinnitus ask for.
pub const DEFAULT_NOTCH_Q: f64 = 2.8;

/// Everything a preset stores.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Preset {
    #[serde(default = "schema_default")]
    pub schema: u32,
    pub name: String,
    #[serde(default = "bands_default")]
    pub bands: Vec<Band>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub knee: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probe: Option<ProbeSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeat: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created: Option<String>,
}

fn schema_default() -> u32 {
    SCHEMA
}

fn bands_default() -> Vec<Band> {
    vec![Band::off(); N_BANDS]
}

impl Preset {
    /// A preset from all bands.
    pub fn new(name: &str, bands: [Band; N_BANDS]) -> Preset {
        Preset {
            schema: SCHEMA,
            name: name.to_string(),
            bands: bands.to_vec(),
            volume: None,
            knee: None,
            probe: None,
            repeat: None,
            comment: None,
            created: None,
        }
    }

    /// The factory preset: one notch at 4 kHz, Q 2.8, order 1.  The other five
    /// bands are pre-set to sensible shapes (bell, both shelves, both cuts) but
    /// switched off, so the sound on first start is unchanged and the shapes are
    /// one click away.
    pub fn factory() -> Preset {
        let mut bands = [Band::off(); N_BANDS];
        bands[0] = Band {
            kind: FilterKind::Notch,
            freq: DEFAULT_NOTCH_FREQ,
            q: DEFAULT_NOTCH_Q,
            bw_oct: crate::dsp::biquad::DEFAULT_BW_OCT,
            gain_db: 0.0,
            order: 1,
            enabled: true,
        };
        bands[1] = Band {
            kind: FilterKind::Bell,
            freq: 250.0,
            q: 1.0,
            ..Band::off()
        };
        bands[2] = Band {
            kind: FilterKind::LowShelf,
            freq: 120.0,
            q: 0.707,
            ..Band::off()
        };
        bands[3] = Band {
            kind: FilterKind::HighShelf,
            freq: 6000.0,
            q: 0.707,
            ..Band::off()
        };
        bands[4] = Band {
            kind: FilterKind::LowCut,
            freq: 60.0,
            q: 0.707,
            ..Band::off()
        };
        bands[5] = Band {
            kind: FilterKind::HighCut,
            freq: 16_000.0,
            q: 0.707,
            ..Band::off()
        };
        let mut p = Preset::new(DEFAULT_PRESET_NAME, bands);
        p.comment = Some(format!(
            "Notch at {DEFAULT_NOTCH_FREQ:.0} Hz, Q {DEFAULT_NOTCH_Q} — move it to your own frequency (menu: Measure tone)."
        ));
        p
    }

    /// All filters bypassed.
    pub fn flat() -> Preset {
        Preset::new("Flat (all filters off)", [Band::off(); N_BANDS])
    }

    /// Starting point for the TMNMT measurement: one fourth-order band stop on
    /// the standard 1 kHz test tone, half an octave wide, everything else off.
    /// Center frequency and bandwidth are the only knobs that shape it.
    pub fn tmnmt() -> Preset {
        let mut bands = [Band::off(); N_BANDS];
        bands[0] = Band {
            kind: FilterKind::BandStop,
            freq: 1000.0,
            bw_oct: crate::dsp::biquad::DEFAULT_BW_OCT,
            enabled: true,
            ..Band::off()
        };
        let mut p = Preset::new(TMNMT_PRESET_NAME, bands);
        p.comment = Some(
            "Fourth-order Butterworth band stop: -3 dB at 841 Hz and 1189 Hz, full stop band, no Q.".to_string(),
        );
        p
    }

    /// The bands, padded/truncated to exactly `N_BANDS`.
    pub fn band_array(&self) -> [Band; N_BANDS] {
        let mut out = [Band::off(); N_BANDS];
        for (i, b) in self.bands.iter().take(N_BANDS).enumerate() {
            out[i] = *b;
        }
        out
    }

    /// `YYYY-MM-DD HH:MM:SS` — the format the older files use.
    pub fn now() -> String {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        // Civil days algorithm (Howard Hinnant) — no date crate needed.
        let days = secs.div_euclid(86_400);
        let rem = secs.rem_euclid(86_400);
        let (h, m, s) = (rem / 3600, (rem % 3600) / 60, rem % 60);
        let z = days + 719_468;
        let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
        let doe = z - era * 146_097;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let y = yoe + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let mth = if mp < 10 { mp + 3 } else { mp - 9 };
        let y = if mth <= 2 { y + 1 } else { y };
        format!("{y:04}-{mth:02}-{d:02} {h:02}:{m:02}:{s:02}")
    }

    pub fn to_json(&self) -> String {
        // Pretty, and stable: the fields are a struct, so the order is fixed.
        serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".into())
    }

    pub fn from_json(text: &str) -> Result<Preset, String> {
        serde_json::from_str::<Preset>(text).map_err(|e| e.to_string())
    }
}

/// A preset plus where it came from.
#[derive(Clone, Debug)]
pub struct PresetInfo {
    pub preset: Preset,
    /// `None` for the built-in fallbacks.
    pub path: Option<PathBuf>,
    /// True when the file is in the user directory (may be overwritten/deleted).
    pub editable: bool,
}

/// Application directories (`~/.config/notchedmusic`, `~/.local/share/notchedmusic`).
pub fn project_dirs() -> ProjectDirs {
    ProjectDirs::from("", "", "notchedmusic").expect("no writable config directory")
}

pub use directories::ProjectDirs;

/// Directories that are searched for presets, in order (first hit wins).
pub fn preset_dirs() -> Vec<PathBuf> {
    if let Ok(list) = std::env::var("NM_PRESET_PATH") {
        return list
            .split(':')
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .collect();
    }
    let mut dirs = vec![user_preset_dir()];
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            dirs.push(parent.join("presets"));
        }
    }
    // Running from a source tree: `target/debug/notched-music` → ../../presets
    if let Ok(exe) = std::env::current_exe() {
        if let Some(tree) = exe.ancestors().nth(3) {
            let candidate = tree.join("presets");
            if !dirs.contains(&candidate) {
                dirs.push(candidate);
            }
        }
    }
    dirs
}

pub fn user_config_dir() -> PathBuf {
    project_dirs().config_dir().to_path_buf()
}

pub fn user_preset_dir() -> PathBuf {
    user_config_dir().join("presets")
}

/// File name for a preset name (kept readable, no path tricks).
pub fn file_name_for(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => out.push('_'),
            ' ' => out.push('_'),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    let trimmed = out.trim_matches('_').to_string();
    format!(
        "{}.json",
        if trimmed.is_empty() {
            "preset"
        } else {
            &trimmed
        }
    )
}

/// Read every preset from all directories; the user directory wins over the
/// shipped one.  Always ends with the built-ins so the menu is never empty.
pub fn load_all() -> Vec<PresetInfo> {
    let mut out: Vec<PresetInfo> = Vec::new();
    let mut names: Vec<String> = Vec::new();
    for dir in preset_dirs() {
        let editable = dir == user_preset_dir();
        let entries = match fs::read_dir(&dir) {
            Ok(rd) => rd,
            Err(_) => continue,
        };
        let mut files: Vec<PathBuf> = entries
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("json"))
            .collect();
        files.sort();
        for path in files {
            let Ok(text) = fs::read_to_string(&path) else {
                continue;
            };
            match Preset::from_json(&text) {
                Ok(mut preset) => {
                    if preset.name.trim().is_empty() {
                        preset.name = path
                            .file_stem()
                            .map(|s| s.to_string_lossy().to_string())
                            .unwrap_or_else(|| "preset".into());
                    }
                    if names.iter().any(|n| n == &preset.name) {
                        continue;
                    }
                    names.push(preset.name.clone());
                    out.push(PresetInfo {
                        preset,
                        path: Some(path),
                        editable,
                    });
                }
                Err(e) => {
                    eprintln!("notchedmusic: ignoring {}: {}", path.display(), e);
                }
            }
        }
    }
    for builtin in [Preset::factory(), Preset::tmnmt(), Preset::flat()] {
        if !names.iter().any(|n| n == &builtin.name) {
            out.push(PresetInfo {
                preset: builtin,
                path: None,
                editable: false,
            });
        }
    }
    out.sort_by_key(|a| a.preset.name.to_lowercase());
    out
}

/// Write a preset into the user directory.
pub fn save_user(preset: &Preset) -> Result<PathBuf, String> {
    let dir = user_preset_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let path = dir.join(file_name_for(&preset.name));
    let mut out = preset.clone();
    out.schema = SCHEMA;
    if out.created.is_none() {
        out.created = Some(Preset::now());
    }
    fs::write(&path, out.to_json()).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(path)
}

/// Delete a preset from the user directory.
pub fn delete_user(name: &str) -> Result<bool, String> {
    let path = user_preset_dir().join(file_name_for(name));
    match fs::remove_file(&path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// Where the automatic "Last Settings" file lives.
pub fn last_settings_path() -> PathBuf {
    user_config_dir().join(LAST_SETTINGS_NAME.to_lowercase().replace(' ', "-") + ".json")
}

/// Remember the current state; silently does nothing if the disk complains —
/// losing a remembered preset must never stop the music.
pub fn save_last_settings(preset: &Preset) -> Option<PathBuf> {
    let mut p = preset.clone();
    p.name = LAST_SETTINGS_NAME.into();
    p.created = Some(Preset::now());
    let path = last_settings_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).ok()?;
    }
    fs::write(&path, p.to_json()).ok()?;
    Some(path)
}

pub fn load_last_settings() -> Option<Preset> {
    let text = fs::read_to_string(last_settings_path()).ok()?;
    Preset::from_json(&text).ok()
}

/// The preset the program starts with: "Last Settings" when it exists, the
/// factory notch otherwise.
pub fn start_preset() -> Preset {
    load_last_settings().unwrap_or_else(Preset::factory)
}
