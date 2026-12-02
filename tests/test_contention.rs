// SPDX-License-Identifier: Apache-2.0
//! Who is allowed to touch the audio thread, and who is not.
//!
//! The audible symptom this guards against is a short dropout that the app
//! itself does not report as a buffer underrun: the callback finds the filters
//! locked by the interface and lets a whole hardware period go by.  Every read
//! the window performs while it is just sitting there — fill, level, counters,
//! boost warning — therefore has to work without the audio mutex.

use notchedmusic::audio::device::AudioCore;
use notchedmusic::audio::ring::ring;
use notchedmusic::dsp::EqEngine;
use notchedmusic::dsp::pump::Pump;
use notchedmusic::dsp::{self, Band, FilterKind};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn fresh_core(rate: f64) -> AudioCore {
    let (_w, r) = ring(4096, 2);
    AudioCore::new(EqEngine::new(rate, 2), Pump::new(rate), r, 2, rate)
}

/// The status line may not be one more thread in front of the callback.
#[test]
fn the_status_line_never_waits_for_the_audio_core() {
    let rate = 48_000.0f64;
    let (mut w, reader) = ring(48_000, 2);
    let core = Arc::new(Mutex::new(fresh_core(rate)));
    let counters = core.lock().unwrap().counters();
    let fill = reader.watcher();

    let full = vec![0.4f32; 512 * 2];
    for _ in 0..8 {
        w.write(&full, 512);
    }

    // Someone is changing filters: the mutex is held for a fifth of a second.
    let held = Arc::clone(&core);
    let holder = std::thread::spawn(move || {
        let _guard = held.lock().unwrap();
        std::thread::sleep(Duration::from_millis(400));
    });
    std::thread::sleep(Duration::from_millis(60));

    let start = Instant::now();
    assert!(fill.buffered() > 0, "the fill readout waited for the mutex");
    let _ = (
        counters.underruns.load(Ordering::Relaxed),
        counters.missing_frames.load(Ordering::Relaxed),
        counters.blocked.load(Ordering::Relaxed),
        counters.peak_bits.load(Ordering::Relaxed),
    );
    let took = start.elapsed();
    holder.join().unwrap();
    assert!(
        took < Duration::from_millis(200),
        "reading the status line took {took:?} — it went through the audio mutex"
    );
}

/// The little level bar has to be fed by the callback, not by a poller.
#[test]
fn the_level_bar_gets_its_numbers_from_the_callback() {
    let rate = 48_000.0f64;
    let (mut w, reader) = ring(16_384, 2);
    let mut c = AudioCore::new(EqEngine::new(rate, 2), Pump::new(rate), reader, 2, rate);
    c.set_active(true);

    let tone: Vec<f32> = (0..1024 * 2)
        .map(|i| {
            let t = (i as f64 / 2.0) / rate;
            (2.0 * std::f64::consts::TAU * 440.0 * t).sin() as f32 * 0.5
        })
        .collect();
    for _ in 0..8 {
        w.write(&tone, 1024);
    }
    let mut out = vec![0.0f32; 512 * 2];
    for _ in 0..8 {
        c.render(&mut out, 512);
    }
    let peak = f64::from_bits(c.counters.peak_bits.load(Ordering::Relaxed));
    let rms = f64::from_bits(c.counters.rms_bits.load(Ordering::Relaxed));
    assert!(peak > 0.2, "no peak published (got {peak})");
    assert!(rms > 0.1, "no rms published (got {rms})");
}

/// The boost warning is a GUI calculation over the GUI's own copy of the bands.
#[test]
fn the_boost_warning_computes_from_the_mirror_of_the_bands() {
    let mut bands = [Band::off(); 6];
    bands[0] = Band {
        kind: FilterKind::LowShelf,
        freq: 120.0,
        q: 0.707,
        gain_db: 12.0,
        order: 2,
        enabled: true,
        ..Band::off()
    };
    bands[1] = Band {
        kind: FilterKind::HighShelf,
        freq: 8_000.0,
        q: 0.707,
        gain_db: 6.0,
        order: 1,
        enabled: true,
        ..Band::off()
    };
    let boost = dsp::chain_peak_boost_db(&bands, 48_000.0);
    assert!(
        boost > 10.0,
        "the mirror alone must be enough (got {boost})"
    );
    assert_eq!(dsp::chain_peak_boost_db(&[Band::off(); 6], 48_000.0), 0.0);
}

/// End to end, on the real sound card: play a real file while a stand-in for
/// the window does everything a busy window does.  Skipped without a device or
/// without music (same convention as the decode tests: `NM_TEST_FILE` or
/// `NM_TEST_MUSIK`, default `~/Musik`).
#[test]
fn a_busy_window_does_not_cost_the_music_a_single_frame() {
    use notchedmusic::player::{Output, Player, State};

    let file = match std::env::var("NM_TEST_FILE") {
        Ok(f) => PathBuf::from(f),
        Err(_) => {
            let dir = std::env::var("NM_TEST_MUSIK")
                .map(PathBuf::from)
                .unwrap_or_else(|_| {
                    PathBuf::from(std::env::var("HOME").unwrap_or_default()).join("Musik")
                });
            if !dir.is_dir() {
                eprintln!("no music found, skipping");
                return;
            }
            let mut best: Option<(u64, PathBuf)> = None;
            for e in std::fs::read_dir(&dir).unwrap() {
                let p = e.unwrap().path();
                if let Ok(m) = std::fs::metadata(&p) {
                    if m.len() > 200_000
                        && p.extension().is_some()
                        && best.as_ref().is_none_or(|(s, _)| m.len() < *s)
                    {
                        best = Some((m.len(), p));
                    }
                }
            }
            match best {
                Some((_, p)) => p,
                None => {
                    eprintln!("no playable file in {dir:?}, skipping");
                    return;
                }
            }
        }
    };
    if !file.is_file() {
        eprintln!("{file:?} is not a file, skipping");
        return;
    }

    let mut player = Player::with_output(Output {
        device_id: None,
        rate: 48_000,
        silent: false,
        // Same knob as the busy-window test in test_output.rs, so the period
        // can be compared on the same run.
        buffer_ms: std::env::var("NM_TEST_BUFFER_MS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0),
    });
    if !player.is_ready() {
        eprintln!("no output device, skipping");
        return;
    }
    let mut band = Band::off();
    band.kind = FilterKind::Bell;
    band.freq = 1_000.0;
    band.q = 1.0;
    band.gain_db = 4.0;
    band.enabled = true;
    let _ = player.set_band(0, &band);
    player.set_probe(notchedmusic::dsp::pump::ProbeSettings {
        enabled: true,
        freq: 1_000.0,
        level_db: -24.0,
    });
    player.add_paths(&[file], true);

    let until = Instant::now() + Duration::from_millis(6_000);
    let mut tick = 0u32;
    while Instant::now() < until {
        std::thread::sleep(Duration::from_millis(16));
        tick += 1;
        // what the window does every frame, just without painting
        let st = player.status();
        let _ = player.probe_limit();
        let _ = player.fill_seconds();
        let _ = dsp::chain_peak_boost_db(&player.bands(), st.sample_rate.max(1.0));
        // and what it does while a knob is being dragged
        if tick % 3 == 0 {
            let mut b = player.bands()[0];
            b.freq = 800.0 + (tick as f64 % 400.0);
            let _ = player.set_band(0, &b);
        }
    }
    player.stop();
    // The feeder publishes the status every ten milliseconds; give it a moment
    // so the numbers below are the end of the run and not a stale frame.
    for _ in 0..20 {
        std::thread::sleep(Duration::from_millis(20));
        if player.status().state == State::Stopped {
            break;
        }
    }

    let st = player.status();
    eprintln!(
        "busy window while playing: {} underruns, {} silent frames, {} waited callbacks, \
         fill {:.0} ms, period {:.0} ms, state {:?}",
        st.underruns,
        st.missing_frames,
        st.blocked,
        st.fill_frames as f64 * 1000.0 / 48_000.0,
        st.buffer_ms,
        st.state
    );
    assert_eq!(st.state, State::Stopped);
    assert_eq!(st.underruns, 0, "a busy window starved the sound card");
    assert_eq!(st.blocked, 0, "the callback had to wait for the interface");
}
