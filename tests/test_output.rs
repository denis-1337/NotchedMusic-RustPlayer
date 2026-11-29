// SPDX-License-Identifier: Apache-2.0
//! Talking to a real sound card.  Every test here steps aside when the machine
//! has no usable output, so it also passes on a headless runner.

use notchedmusic::audio::device::{AudioCore, Sink, list_devices};
use notchedmusic::dsp::Band;
use notchedmusic::dsp::EqEngine;
use notchedmusic::dsp::pump::Pump;
use std::sync::atomic::Ordering;

/// Same shape as the real audio core: three filters, then volume and probe.
fn core(channels: usize, rate: f64, reader: notchedmusic::audio::ring::Reader) -> AudioCore {
    let mut engine = EqEngine::new(rate, channels);
    let mut band = Band::off();
    band.enabled = true;
    band.freq = 4000.0;
    band.q = 2.8;
    engine.set_band(0, &band).expect("the notch fits any rate");
    AudioCore::new(engine, Pump::new(rate), reader, channels, rate)
}

/// Keep a quiet tone flowing into the real output for three seconds and make sure
/// the stream neither starves nor dies.
#[test]
fn the_real_output_survives_a_few_seconds_of_audio() {
    if list_devices().is_empty() {
        eprintln!("no output device on this machine: test skipped");
        return;
    }
    let opened = Sink::open(None, 48_000, core);
    let (sink, mut writer) = match opened {
        Ok(pair) => pair,
        Err(e) => {
            eprintln!("cannot open the default output ({e}): test skipped");
            return;
        }
    };
    sink.play();

    let block = 256;
    let mut buffer = vec![0f32; block * 2];
    let mut phase = 0u64;
    let start = std::time::Instant::now();
    while start.elapsed() < std::time::Duration::from_secs(3) {
        // Fill ahead the way the feeder thread does, then let the callback eat.
        while writer.free() > block * 4 {
            for i in 0..block {
                let t = (phase + i as u64) as f64;
                let s =
                    0.05 * (t * (std::f64::consts::TAU * 1000.0 / sink.sample_rate)).sin() as f32;
                buffer[2 * i] = s;
                buffer[2 * i + 1] = s;
            }
            phase += block as u64;
            if writer.write(&buffer, block) < block {
                break;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }

    let (missing, underruns) = {
        let guard = sink.core.lock().expect("core lock");
        (
            guard.missing_frames.load(Ordering::Relaxed),
            guard.underruns.load(Ordering::Relaxed),
        )
    };
    println!(
        "{:.1} s through “{}” at {:.0} Hz: {missing} missing frames, {underruns} underruns",
        start.elapsed().as_secs_f32(),
        sink.device_name,
        sink.sample_rate
    );
    assert_eq!(
        underruns, 0,
        "the output starved ({missing} missing frames)"
    );
    drop(sink);
}
