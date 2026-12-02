// SPDX-License-Identifier: Apache-2.0
//! Presets: factory defaults, JSON shape, compatibility with files written by
//! earlier versions, and the user preset directory.

use notchedmusic::dsp::{Band, FilterKind, N_BANDS};
use notchedmusic::presets::{DEFAULT_NOTCH_FREQ, DEFAULT_NOTCH_Q, LAST_SETTINGS_NAME, Preset};

#[test]
fn the_factory_preset_is_the_deep_single_notch() {
    let p = Preset::factory();
    assert_eq!(p.name, "Notched Music");
    let bands = p.band_array();
    assert_eq!(bands[0].kind, FilterKind::Notch);
    assert_eq!(bands[0].freq, DEFAULT_NOTCH_FREQ);
    assert_eq!(bands[0].q, DEFAULT_NOTCH_Q);
    assert_eq!(bands[0].order, 1);
    assert!(bands[0].enabled);
    assert!(!bands[1].enabled);
    assert!(!bands[2].enabled);
}

#[test]
fn json_survives_a_round_trip() {
    let mut p = Preset::factory();
    p.bands[1] = Band {
        kind: FilterKind::Bell,
        freq: 120.0,
        q: 0.7,
        gain_db: -4.5,
        order: 2,
        enabled: true,
        ..Band::off()
    };
    p.volume = Some(0.8);
    p.knee = Some(0.9);
    let text = p.to_json();
    let back = Preset::from_json(&text).unwrap();
    assert_eq!(back.band_array()[1].kind, FilterKind::Bell);
    assert_eq!(back.band_array()[1].gain_db, -4.5);
    assert_eq!(back.volume, Some(0.8));
    assert_eq!(back.knee, Some(0.9));
}

#[test]
fn a_file_with_only_three_bands_and_no_extras_still_loads() {
    // Exactly what the first releases wrote.
    let text = r#"{
        "schema": 1,
        "name": "alt",
        "bands": [
            {"kind": "notch", "freq": 3000.0, "q": 2.0, "gain_db": 0.0, "order": 1, "enabled": true},
            {"kind": "bell", "freq": 200.0, "q": 1.0, "gain_db": 3.0, "order": 1, "enabled": false},
            {"kind": "notch", "freq": 9000.0, "q": 8.0, "gain_db": 0.0, "order": 2, "enabled": true}
        ]
    }"#;
    let p = Preset::from_json(text).unwrap();
    let bands = p.band_array();
    assert_eq!(bands[0].freq, 3000.0);
    assert_eq!(bands[2].order, 2);
    assert_eq!(p.volume, None);
    assert_eq!(p.band_array().len(), N_BANDS);
}

#[test]
fn unknown_or_missing_fields_do_not_sink_a_preset() {
    let text = r#"{
        "schema": 1,
        "name": "misc",
        "something_new": 17,
        "bands": [
            {"kind": "notch", "freq": 1000.0, "enabled": true},
            {"kind": "bell", "freq": 2000.0, "enabled": false}
        ]
    }"#;
    let p = Preset::from_json(text).unwrap();
    let bands = p.band_array();
    assert_eq!(bands[0].freq, 1000.0);
    // The missing band is filled in as switched off, so nothing sounds by accident.
    assert!(!bands[2].enabled);
}

#[test]
fn a_broken_file_is_reported_and_not_silently_mangled() {
    assert!(Preset::from_json("{ not json").is_err());
}

#[test]
fn last_settings_land_in_the_named_file() {
    let dir = std::env::temp_dir().join(format!("nm-presets-{}", std::process::id()));
    // SAFETY: this test process does not start other threads here.
    unsafe { std::env::set_var("XDG_CONFIG_HOME", &dir) };
    let mut p = Preset::factory();
    p.name = "Eigener".into();
    p.bands[0].freq = 6300.0;
    let written = presets_write(&p);
    assert!(
        written,
        "writing last settings must work in a temp directory"
    );
    let back = notchedmusic::presets::load_last_settings().expect("last settings must be readable");
    assert_eq!(back.name, LAST_SETTINGS_NAME);
    assert_eq!(back.bands[0].freq, 6300.0);
    let _ = std::fs::remove_dir_all(&dir);
}

fn presets_write(p: &Preset) -> bool {
    notchedmusic::presets::save_last_settings(p).is_some()
}
