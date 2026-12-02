// SPDX-License-Identifier: Apache-2.0
//! Player wiring without a sound card.

use notchedmusic::player::{Output, Player};
use notchedmusic::presets::Preset;

fn silent_player() -> Player {
    Player::with_output(Output {
        device_id: None,
        rate: 48_000,
        silent: true,
        buffer_ms: 0,
    })
}

#[test]
fn factory_preset_is_live_after_construction() {
    let mut p = silent_player();
    p.apply_preset(&Preset::factory()).expect("apply factory");
    let bands = p.bands();
    println!(
        "bands: {:?}",
        bands
            .iter()
            .map(|b| (b.enabled, b.freq, b.q))
            .collect::<Vec<_>>()
    );
    println!("response at 4 kHz: {:.1} dB", p.response_db(4000.0));
    assert!(bands[0].enabled, "filter 1 must be on out of the box");
    assert!(
        p.response_db(4000.0) < -50.0,
        "notch is not in the audio path: {:.1} dB at 4 kHz",
        p.response_db(4000.0)
    );
    assert!(
        p.response_db(1000.0).abs() < 0.5,
        "1 kHz should be untouched"
    );
}

#[test]
fn filters_survive_an_output_change() {
    let mut p = silent_player();
    let mut band = notchedmusic::dsp::Band::off();
    band.enabled = true;
    band.freq = 750.0;
    band.q = 4.0;
    p.set_band(1, &band).expect("set band");
    p.set_output(Output {
        device_id: None,
        rate: 44_100,
        silent: true,
        buffer_ms: 0,
    })
    .expect("switching to another silent output works");
    println!(
        "after output change: {:?}, {:.1} dB at 750 Hz",
        p.bands()[1],
        p.response_db(750.0)
    );
    assert!(p.bands()[1].enabled);
    assert!(
        p.response_db(750.0) < -50.0,
        "filter lost when the output changed"
    );
}

#[test]
fn a_bad_band_is_reported_even_without_sound() {
    let p = silent_player();
    let mut band = notchedmusic::dsp::Band::off();
    band.q = 1.0e9;
    let err = p.set_band(0, &band).unwrap_err().to_string();
    println!("{err}");
    assert!(!p.bands()[0].enabled, "an invalid band must not be stored");
}

#[test]
fn a_band_stop_preset_from_a_faster_machine_still_loads() {
    // Written on a 192 kHz machine, played through an 8 kHz output.  The centre
    // frequency has to be pulled in far enough that the stop band's own upper
    // edge stays under Nyquist; if it were not, the preset would be refused and
    // the status bar would read "filter is unstable" instead of making sound.
    let mut p = Player::with_output(Output {
        device_id: None,
        rate: 8_000,
        silent: true,
        buffer_ms: 0,
    });
    let mut band = notchedmusic::dsp::Band::off();
    band.enabled = true;
    band.kind = notchedmusic::dsp::biquad::FilterKind::BandStop;
    band.freq = 30_000.0;
    band.bw_oct = 1.5;
    let preset = Preset::new("far away", [band; notchedmusic::dsp::N_BANDS]);
    p.apply_preset(&preset).expect("a preset must always load");
    let got = p.bands()[0];
    println!(
        "band stop pulled from 30 kHz to {:.1} Hz on an 8 kHz output",
        got.freq
    );
    assert!(
        got.freq > 100.0 && got.freq < 4_000.0,
        "pulled to a silly place: {} Hz",
        got.freq
    );
    let at = p.response_db(got.freq);
    assert!(
        at < -50.0,
        "band stop not in the path after the clamp: {at:.1} dB"
    );
    let (lo, hi) = notchedmusic::dsp::biquad::bandstop_edges(got.freq, got.bw_oct);
    assert!(
        hi < 4_000.0,
        "upper edge {hi:.1} Hz is over Nyquist of an 8 kHz output"
    );
    assert!(
        lo > 20.0,
        "lower edge {lo:.1} Hz is under what a card can play"
    );
}
