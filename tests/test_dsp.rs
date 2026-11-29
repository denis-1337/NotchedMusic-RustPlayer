// SPDX-License-Identifier: Apache-2.0
//! Filter maths, the filter chain under live changes, and the resampler.

use notchedmusic::dsp::resample::Resampler;
use notchedmusic::dsp::{Chain, Coefs, biquad};

const FS: f64 = 48_000.0;

fn tone(freq: f64, frames: usize, amp: f64) -> Vec<f32> {
    (0..frames)
        .flat_map(|i| {
            let s = (amp * (freq * std::f64::consts::TAU * i as f64 / FS).sin()) as f32;
            [s, s]
        })
        .collect()
}

/// Left channel only — everything here is interleaved stereo.
fn mono(samples: &[f32]) -> Vec<f32> {
    samples.iter().step_by(2).copied().collect()
}

fn goertzel(samples: &[f32], freq: f64) -> f64 {
    let n = samples.len();
    let w = 2.0 * std::f64::consts::PI * freq / FS;
    let c = 2.0 * w.cos();
    let (mut s1, mut s2) = (0.0f64, 0.0f64);
    for &x in samples {
        let s0 = x as f64 + c * s1 - s2;
        s2 = s1;
        s1 = s0;
    }
    let re = s1 - s2 * w.cos();
    let im = s2 * w.sin();
    2.0 * re.hypot(im) / n as f64
}

fn max_step(samples: &[f32]) -> f32 {
    samples
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0f32, f32::max)
}

#[test]
fn a_notch_is_deep_and_narrow() {
    let c = biquad::notch(4000.0, FS, 2.8).unwrap();
    let at = c.response_db(4000.0, FS);
    let octave = c.response_db(2000.0, FS).max(c.response_db(8000.0, FS));
    println!("notch 4k Q2.8: {at:.1} dB at f0, {octave:.3} dB one octave away");
    assert!(at < -100.0, "notch is only {at:.1} dB deep");
    // A Q of 2.8 is wide: one octave away there is still a audible shoulder.
    assert!(
        octave.abs() < 0.3,
        "one octave away should be near flat, got {octave:.3}"
    );
    let (low, high) =
        biquad::crossings_db(&[c], FS, biquad::NOTCH_LEVEL_DB, 4000.0, 20.0, 20_000.0).unwrap();
    println!("−3 dB width: {low:.0} … {high:.0} Hz");
    assert!(
        low < 3400.0 && high > 4700.0,
        "notch too narrow: {low}…{high}"
    );
}

#[test]
fn a_bell_reaches_its_gain_and_a_cascade_doubles_it() {
    let one = biquad::bell(3000.0, FS, 1.0, -12.0).unwrap();
    assert!(
        (one.response_db(3000.0, FS) + 12.0).abs() < 0.01,
        "bell at f0 = {:.3} dB",
        one.response_db(3000.0, FS)
    );
    let both = biquad::cascade_response_db(&[one, one], 3000.0, FS);
    assert!(
        (both + 24.0).abs() < 0.02,
        "two bells in series = {both:.3} dB"
    );
}

#[test]
fn the_chain_is_a_plain_cascade_of_its_sections() {
    let frames = 2048;
    let mut chain = Chain::new(2);
    chain.set_section(0, biquad::notch(1000.0, FS, 8.0).unwrap(), 0);
    chain.set_section(1, biquad::bell(4000.0, FS, 1.0, 6.0).unwrap(), 0);
    let mut buffer = tone(1000.0, frames, 0.3);
    let mut reference: Vec<f32> = buffer.clone();
    for c in [
        biquad::notch(1000.0, FS, 8.0).unwrap(),
        biquad::bell(4000.0, FS, 1.0, 6.0).unwrap(),
    ] {
        apply_direct(c, &mut reference);
    }
    chain.process(&mut buffer, frames);
    let mut worst = 0f32;
    for i in 1024..frames {
        for ch in 0..2 {
            worst = worst.max((buffer[i * 2 + ch] - reference[i * 2 + ch]).abs());
        }
    }
    println!("chain vs. direct cascade, worst difference: {worst:e}");
    assert!(
        worst < 1e-5,
        "chain differs from the plain cascade by {worst}"
    );
}

/// Straight df2T over interleaved stereo, only the first channel matters but we
/// run both so the comparison is honest.
fn apply_direct(c: Coefs, buf: &mut [f32]) {
    let mut st = [[0f64; 4]; 2];
    for frame in buf.chunks_exact_mut(2) {
        for (ch, sample) in frame.iter_mut().enumerate() {
            let x = *sample as f64;
            let y = c.b0 * x + st[ch][0];
            st[ch][0] = c.b1 * x - c.a1 * y + st[ch][1];
            st[ch][1] = c.b2 * x - c.a2 * y;
            *sample = y as f32;
        }
    }
}

/// The point of the whole program: switching filters while music plays.
///
/// The stimulus is one continuous tone (a tone restarted per block would jump
/// in phase at every boundary and that click goes straight through the notch),
/// and every measurement window covers a whole number of cycles so the
/// rectangular window does not leak.
#[test]
fn switching_filters_live_works_and_stays_quiet() {
    const SWITCH: usize = 1000;
    const TOTAL: usize = 2800;
    const WINDOW: usize = 480; // exactly 40 cycles of 4 kHz at 48 kHz
    let notch = biquad::notch(4000.0, FS, 2.8).unwrap();

    // (a) Switching the notch IN makes the tone disappear.
    let run_in = |fade: i64| -> (f64, f32) {
        let mut chain = Chain::new(2);
        let signal = tone(4000.0, TOTAL, 0.3);
        let mut out: Vec<f32> = Vec::with_capacity(signal.len());
        let mut done = 0;
        let mut switched = false;
        while done < TOTAL {
            let n = 256.min(TOTAL - done);
            let mut chunk = signal[done * 2..(done + n) * 2].to_vec();
            chain.process(&mut chunk, n);
            out.extend_from_slice(&chunk);
            done += n;
            if !switched && done >= SWITCH {
                chain.set_section(0, notch, fade);
                switched = true;
            }
        }
        assert!(switched);
        let left = mono(&out);
        let before = goertzel(&left[SWITCH - WINDOW..SWITCH], 4000.0);
        let after = goertzel(&left[SWITCH + 1200..SWITCH + 1200 + WINDOW], 4000.0);
        (20.0 * (before / after.max(1e-15)).log10(), 0.0)
    };

    // (b) Switching it back OUT must not click: without the fade the tone is
    // back at full level in a single sample.
    let run_out = |fade: i64| -> (f64, f32) {
        let mut chain = Chain::new(2);
        chain.set_section(0, notch, 0);
        let signal = tone(4000.0, TOTAL, 0.3);
        let mut out: Vec<f32> = Vec::with_capacity(signal.len());
        let mut done = 0;
        let mut switched = false;
        while done < TOTAL {
            let n = 256.min(TOTAL - done);
            let mut chunk = signal[done * 2..(done + n) * 2].to_vec();
            chain.process(&mut chunk, n);
            out.extend_from_slice(&chunk);
            done += n;
            if !switched && done >= SWITCH {
                chain.set_section(0, Coefs::IDENTITY, fade);
                switched = true;
            }
        }
        assert!(switched);
        let left = mono(&out);
        let after = goertzel(&left[SWITCH + 1200..SWITCH + 1200 + WINDOW], 4000.0);
        let jump = max_step(&out[SWITCH * 2..SWITCH * 2 + (fade as usize + 128) * 2]);
        (after, jump)
    };

    let in_faded = run_in(288); // 6 ms, what the app uses
    println!("notch switched in: {:.1} dB down", in_faded.0);
    assert!(
        in_faded.0 > 100.0,
        "the tone did not disappear ({:.1} dB)",
        in_faded.0
    );

    let soft = run_out(288);
    let hard = run_out(0);
    // A 0.3 amplitude 4 kHz tone moves at most 2·A·sin(pi·f/fs) ≈ 0.155 per sample.
    let slew = 2.0 * 0.3 * (std::f64::consts::PI * 4000.0 / FS).sin() as f32;
    println!(
        "notch removed: crossfade jump {:.4}, hard jump {:.4}, natural slew {:.4}",
        soft.1, hard.1, slew
    );
    assert!(soft.0 > 0.29, "the tone did not come back ({})", soft.0);
    assert!(
        hard.1 > 1.5 * slew,
        "the hard switch was expected to click, measured {}",
        hard.1
    );
    assert!(
        soft.1 <= slew * 1.2,
        "the crossfade still clicked: {} (tone slew {slew})",
        soft.1
    );
}

#[test]
fn the_resampler_keeps_the_length_and_blocks_aliasing() {
    let frames = 32_768;
    let mut input: Vec<f32> = Vec::with_capacity(frames * 2);
    for i in 0..frames {
        let s = (std::f64::consts::TAU * 1_000.0 * i as f64 / 44_100.0).sin() as f32;
        input.extend_from_slice(&[s, s]);
    }
    let mut r = Resampler::new(44_100.0, 48_000.0, 2).unwrap();
    let mut out: Vec<f32> = Vec::new();
    r.push(&input, frames, &mut out);
    r.flush(&mut out);
    let expected = frames as f64 * 48_000.0 / 44_100.0;
    let got = out.len() as f64 / 2.0;
    println!("44.1k -> 48k: {got:.0} frames, expected about {expected:.0}");
    assert!(
        (got - expected).abs() < 0.02 * expected,
        "wrong length {got}"
    );
    let level = goertzel(&mono(&out[4096..]), 1_000.0);
    println!("level of the 1 kHz tone after upsampling: {level:.4}");
    assert!(
        (level - 1.0).abs() < 0.02,
        "upsampling changed the level to {level}"
    );

    // Downsampling must throw away what would fold back: a tone close to the
    // new Nyquist limit has to be gone afterwards.
    let mut hiss: Vec<f32> = Vec::with_capacity(frames * 2);
    for i in 0..frames {
        let s = (std::f64::consts::TAU * 21_000.0 * i as f64 / 44_100.0).sin() as f32;
        hiss.extend_from_slice(&[s, s]);
    }
    let mut down = Resampler::new(44_100.0, 32_000.0, 2).unwrap();
    let mut out2: Vec<f32> = Vec::new();
    down.push(&hiss, frames, &mut out2);
    down.flush(&mut out2);
    // 21 kHz folded into a 32 kHz stream would appear at 11 kHz.
    let folded = goertzel(&mono(&out2[4096..]), 11_000.0);
    println!("21 kHz tone after 44.1k -> 32k, level at 11 kHz: {folded:.5}");
    assert!(folded < 0.005, "aliasing got through: {folded}");
}

#[test]
fn impossible_filters_are_refused() {
    assert!(
        biquad::notch(1000.0, FS, 1.0e9).is_err(),
        "Q 1e9 was accepted"
    );
    assert!(biquad::notch(0.0, FS, 1.0).is_err(), "0 Hz was accepted");
    assert!(
        biquad::notch(30_000.0, FS, 1.0).is_err(),
        "above Nyquist was accepted"
    );
    assert!(
        biquad::bell(1000.0, FS, 1.0, 120.0).is_err(),
        "+120 dB accepted"
    );
}
