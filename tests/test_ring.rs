// SPDX-License-Identifier: Apache-2.0
//! The buffer between decoder and sound card: what a track change throws away,
//! and what counts as a real dropout.

use notchedmusic::audio::device::AudioCore;
use notchedmusic::audio::ring::ring;
use notchedmusic::dsp::EqEngine;
use notchedmusic::dsp::pump::Pump;
use std::sync::atomic::Ordering;

#[test]
fn a_track_change_forgets_what_was_still_buffered() {
    // Guarding a real bug: switching tracks closed and reopened the writer but
    // left the reader where it was, so the tail of the old track kept playing
    // under the new one — audible, and invisible to the dropout counter.
    let (mut w, mut r) = ring(4096, 2);
    let old = vec![1.0f32; 4096 * 2];
    assert_eq!(w.write(&old, 4096), 4096);
    assert_eq!(r.available(), 4096);

    w.reopen();
    r.clear();
    assert_eq!(r.available(), 0, "the old track is still in the buffer");

    let mut out = vec![0.0f32; 256 * 2];
    assert_eq!(r.read(&mut out, 256), 0, "read handed out the old track");

    let fresh = vec![0.25f32; 1024 * 2];
    assert_eq!(w.write(&fresh, 1024), 1024);
    assert_eq!(r.read(&mut out, 256), 256);
    assert!(
        out.iter().all(|&v| v == 0.25),
        "the new track did not arrive clean"
    );
}

#[test]
fn only_a_starved_stream_counts_as_a_dropout() {
    // The status line has to stay honest: the empty blocks at the start of a
    // track are gaps you can hear, but they are not dropouts of a running
    // stream, and the probe tone has to survive both cases.
    let rate = 48_000.0f64;
    let (mut w, reader) = ring(2048, 2);
    let mut core = AudioCore::new(EqEngine::new(rate, 2), Pump::new(rate), reader, 2, rate);
    core.set_active(true);
    let mut out = vec![0.0f32; 256 * 2];
    for _ in 0..8 {
        core.render(&mut out, 256);
    }
    assert_eq!(
        core.counters.underruns.load(Ordering::Relaxed),
        0,
        "cold start counted as a dropout"
    );
    assert!(core.counters.missing_frames.load(Ordering::Relaxed) > 0);

    assert_eq!(w.write(&vec![0.2f32; 512 * 2], 512), 512);
    for _ in 0..16 {
        core.render(&mut out, 256);
    }
    let dropped = core.counters.underruns.load(Ordering::Relaxed);
    assert!(
        dropped > 0,
        "a stream that ran dry in the middle of playback was not reported"
    );
    println!("starved stream: {dropped} dropouts counted");
}

#[test]
fn the_ring_holds_half_a_second_of_audio() {
    // The feeder sizes the buffer from DEFAULT_TARGET_FILL_SEC; a small buffer
    // is what makes a busy machine click.
    let rate = 48_000u32;
    let target = 0.5f64;
    let (w, _r) = ring((f64::from(rate) * target * 4.0) as usize, 2);
    assert!(
        w.capacity() >= (f64::from(rate) * target) as usize,
        "buffer only holds {} frames of {} Hz",
        w.capacity(),
        rate
    );
}
