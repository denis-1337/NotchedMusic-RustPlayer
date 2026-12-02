// SPDX-License-Identifier: Apache-2.0
//! Talking to a real sound card.  Every test here steps aside when the machine
//! has no usable output, so it also passes on a headless runner.

use notchedmusic::audio::device::{AudioCore, Sink, list_devices};
use notchedmusic::dsp::Band;
use notchedmusic::dsp::EqEngine;
use notchedmusic::dsp::pump::Pump;
use std::sync::atomic::Ordering;

/// Same shape as the real audio core: six filters, then volume and probe.
fn core(channels: usize, rate: f64, reader: notchedmusic::audio::ring::Reader) -> AudioCore {
    let mut engine = EqEngine::new(rate, channels);
    let mut band = Band::off();
    band.enabled = true;
    band.freq = 4000.0;
    band.q = 2.8;
    engine.set_band(0, &band).expect("the notch fits any rate");
    AudioCore::new(engine, Pump::new(rate), reader, channels, rate)
}

/// The audio callback on a real device, with the window busy at the same time.
///
/// This is the setup that produced dropouts nobody could see: while the file
/// browser is reading a directory, the user is dragging a filter or a preset is
/// being written, the UI thread holds the lock the callback needs.  The callback
/// must then hand over silence and *count* it, never wait and never replay old
/// samples; and a hardware period of a few dozen frames is too short to survive
/// a normal scheduler quantum, so the default has to be around 20 ms.
#[test]
fn the_real_output_survives_a_busy_window() {
    use notchedmusic::presets;
    use std::time::{Duration, Instant};

    if list_devices().is_empty() {
        eprintln!("no output device on this machine: test skipped");
        return;
    }
    // The buffer size is what this test is really about, so it can be driven
    // from the shell: NM_TEST_BUFFER_MS=1 reproduces the old behaviour of taking
    // whatever tiny period the driver offered first.
    let buffer_ms: u32 = std::env::var("NM_TEST_BUFFER_MS")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(0);
    let channels = 2usize;
    let opened = Sink::open(None, 48_000, buffer_ms, core);
    let (sink, mut writer) = match opened {
        Ok(pair) => pair,
        Err(e) => {
            eprintln!("cannot open the default output ({e}): test skipped");
            return;
        }
    };
    sink.play();
    let core = sink.core.clone();
    core.lock().unwrap().set_active(true);

    let block = 1024usize;
    let mut noise = vec![0.1f32; block * channels];
    let mut at = 0usize;
    while at < noise.len() {
        noise[at] = 0.1;
        noise[at + 1] = -0.1;
        at += channels;
    }
    // The way the feeder thread works: the ring stays full, and the callback
    // takes its piece out of it.  Everything the UI does then has a whole ring
    // of audio in front of it instead of one hardware period.
    let fill = |writer: &mut notchedmusic::audio::ring::Writer| {
        while writer.free() >= block {
            writer.write(&noise, block);
        }
    };
    fill(&mut writer);

    // A second and a half of UI-like work in ten millisecond steps: a directory
    // scan (what opening the file browser costs), a preset save, a filter
    // change, and a lock hold long enough that the callback has to fall back on
    // its own.
    let started = Instant::now();
    let mut tick = 0u32;
    let mut holds = 0u32;
    while started.elapsed() < Duration::from_millis(1600) {
        fill(&mut writer);
        let _ = std::fs::read_dir(std::env::temp_dir());
        if tick % 5 == 0 {
            // A preset write, which is what the Save button does on the UI thread.
            let p = presets::Preset::new("stress", [Band::off(); 6]);
            let _ = std::fs::write(
                std::env::temp_dir().join("notchedmusic-stress.json"),
                p.to_json(),
            );
            let mut band = Band::off();
            band.enabled = true;
            band.freq = 1000.0 + tick as f64 * 37.0;
            band.q = 6.0;
            band.order = 2;
            let _ = core.lock().unwrap().set_band(0, &band);
        }
        if tick % 7 == 0 {
            // Deliberately hold the lock the callback needs, the way a UI frame
            // that decodes a header or writes a preset does.
            let _guard = core.lock();
            std::thread::sleep(Duration::from_millis(3));
            holds += 1;
        }
        std::thread::sleep(Duration::from_millis(10));
        tick += 1;
    }
    sink.pause();

    let (missing, underruns) = {
        let guard = core.lock().unwrap();
        (
            guard.counters.missing_frames.load(Ordering::Relaxed),
            guard.counters.underruns.load(Ordering::Relaxed),
        )
    };
    let blocked = sink.counters.blocked.load(Ordering::Relaxed);
    eprintln!(
        "busy window: {underruns} underruns, {missing} silent frames, {blocked} refused \
         callbacks, {holds} lock holds, period {} frames",
        sink.buffer_frames
    );
    // The callback must have refused the locked core instead of waiting for it —
    // the refused callbacks are the whole point of the counter.  One lock hold can
    // cover several periods, so the count has no tight upper bound: with the old
    // tiny period the same window produced 35 refused callbacks instead of 3.
    assert!(
        blocked > 0,
        "the callback never noticed {holds} lock holds: it either waited for the UI \
         or the counter is dead"
    );
    // And a ring full of audio plus a period of 20 ms has to absorb the rest.
    assert_eq!(
        underruns, 0,
        "the real output starved ({missing} silent frames) while the window was busy"
    );
}

/// Keep a quiet tone flowing into the real output for three seconds and make sure
/// the stream neither starves nor dies.
#[test]
fn the_real_output_survives_a_few_seconds_of_audio() {
    if list_devices().is_empty() {
        eprintln!("no output device on this machine: test skipped");
        return;
    }
    let opened = Sink::open(None, 48_000, 0, core);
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
            guard.counters.missing_frames.load(Ordering::Relaxed),
            guard.counters.underruns.load(Ordering::Relaxed),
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
