// SPDX-License-Identifier: Apache-2.0
//! Filter maths, the filter chain under live changes, and the resampler.

use notchedmusic::dsp::biquad::{self, FilterError, FilterKind};
use notchedmusic::dsp::resample::Resampler;
use notchedmusic::dsp::{Band, Chain, Coefs, EqEngine};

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

// ---------------------------------------------------------------------------
// Six shapes, every sample rate, and the probe tone.
// ---------------------------------------------------------------------------

/// Frequency of a pure tone from its lag-one autocorrelation; no window
/// effects, so it works at a frequency that is not a whole analysis bin.
fn frequency_of(samples: &[f32], fs: f64) -> f64 {
    let (mut xy, mut xx, mut yy) = (0.0f64, 0.0f64, 0.0f64);
    for (a, b) in samples.iter().zip(samples.iter().skip(1)) {
        let (a, b) = (f64::from(*a), f64::from(*b));
        xy += a * b;
        xx += a * a;
        yy += b * b;
    }
    let r = (xy / (xx.sqrt() * yy.sqrt())).clamp(-1.0, 1.0);
    r.acos() * fs / std::f64::consts::TAU
}

/// Rate-parameterised Goertzel: amplitude of one sine component.
fn amp_at(samples: &[f32], freq: f64, fs: f64) -> f64 {
    let n = samples.len();
    // Angular frequency: 2*pi*f/fs.  Writing 2.0 * TAU here measures the tone an
    // octave above the one that is playing and reports silence.
    let w = std::f64::consts::TAU * freq / fs;
    let c = 2.0 * w.cos();
    let (mut s1, mut s2) = (0.0f64, 0.0f64);
    for &x in samples {
        let s0 = x as f64 + c * s1 - s2;
        s2 = s1;
        s1 = s0;
    }
    2.0 * (s1 - s2 * w.cos()).hypot(s2 * w.sin()) / n as f64
}

/// Every rate the app can end up on.  A card set to 8 or 22.05 kHz is rare but
/// legal, and a filter that drifts with the rate EQs the wrong note.
const RATES: [f64; 10] = [
    8_000.0, 11_025.0, 16_000.0, 22_050.0, 32_000.0, 44_100.0, 48_000.0, 88_200.0, 96_000.0,
    192_000.0,
];

#[test]
fn every_shape_sits_on_its_frequency_at_every_rate() {
    for &fs in &RATES {
        // A quarter of the sample rate is still far below Nyquist and above the
        // lowest frequency the app offers, so it works at 8 kHz as well as 192.
        let f0 = (fs * 0.2).clamp(30.0, 8_000.0);

        let n = biquad::notch(f0, fs, 8.0).expect("notch");
        let depth = n.response_db(f0, fs);
        assert!(
            depth < -100.0,
            "notch at {f0:.0} Hz on {fs} Hz is only {depth:.1} dB deep"
        );

        for (name, c) in [
            ("low cut", biquad::lowcut(f0, fs, 0.707).expect("low cut")),
            (
                "high cut",
                biquad::highcut(f0, fs, 0.707).expect("high cut"),
            ),
        ] {
            let at = c.response_db(f0, fs);
            assert!(
                (at + 3.0103).abs() < 0.05,
                "{name} at {f0:.0} Hz on {fs} Hz: {at:+.2} dB at f0, want −3.01"
            );
        }

        for (name, c, boost_low) in [
            (
                "low shelf",
                biquad::lowshelf(f0, fs, 0.707, 9.0).expect("low shelf"),
                true,
            ),
            (
                "high shelf",
                biquad::highshelf(f0, fs, 0.707, 9.0).expect("high shelf"),
                false,
            ),
        ] {
            let at = c.response_db(f0, fs);
            // The shelf's labelled frequency is the half-gain point, and with a
            // prewarped design that is the value at f0 itself — not something
            // that has to be searched for.
            assert!(
                (at - 4.5).abs() < 0.05,
                "{name} at {f0:.0} Hz on {fs} Hz: {at:+.2} dB at f0, want half of +9 = +4.50"
            );
            // Three octaves to the boosted side it has to be nearly at +9 dB, and
            // on the other side nearly at 0.
            let up = (f0 * 8.0).min(fs * 0.49);
            let down = (f0 / 8.0).max(fs * 1.0e-4);
            let (boosted, flat) = if boost_low {
                (c.response_db(down, fs), c.response_db(up, fs))
            } else {
                (c.response_db(up, fs), c.response_db(down, fs))
            };
            assert!(
                boosted > 8.4,
                "{name} at {f0:.0} Hz on {fs} Hz: only {boosted:+.2} dB three octaves in"
            );
            assert!(
                flat.abs() < 0.35,
                "{name} at {f0:.0} Hz on {fs} Hz: {flat:+.2} dB on the flat side"
            );
        }

        // And a bell tuned to f0 must reach its gain at f0, at every rate.
        let bell = biquad::bell(f0, fs, 2.0, -6.0).expect("bell");
        let at = bell.response_db(f0, fs);
        assert!(
            (at + 6.0).abs() < 0.05,
            "bell at {f0:.0} Hz on {fs} Hz: {at:+.2} dB at f0, want −6"
        );
    }
}

#[test]
fn the_probe_tone_is_the_frequency_it_claims_at_every_rate() {
    use notchedmusic::dsp::pump::{ProbeSettings, Pump, probe_limit};
    for &fs in &RATES {
        let limit = probe_limit(fs);
        assert!(
            limit < fs * 0.5 && limit >= 1.0,
            "probe limit {limit:.0} Hz is not below Nyquist of {fs} Hz"
        );
        // A request far above the rate gets pulled inside it instead of folding
        // back down as an alias — the bug that made 12 kHz audible at 8 kHz.
        let want = ProbeSettings {
            enabled: true,
            freq: 12_000.0,
            level_db: -18.0,
        };
        let mut pump = Pump::new(fs);
        pump.set_probe(want.freq, want.level_db);
        let got = pump.probe();
        assert!(
            got.freq <= limit + 1e-9,
            "probe at {:.0} Hz on {fs} Hz passes its {limit:.0} Hz limit",
            got.freq
        );

        // Let the ramps settle, then measure a whole number of periods.
        let frames = (fs as usize).min(16_384);
        let mut buf = vec![0.0f32; frames * 2];
        for _ in 0..4 {
            // The pump mixes the tone into whatever is in the buffer, which is
            // the freshly decoded audio in the app and silence here.
            buf.iter_mut().for_each(|v| *v = 0.0);
            pump.process(&mut buf, frames);
        }
        let left: Vec<f32> = buf.iter().step_by(2).copied().collect();
        let level = ProbeSettings {
            enabled: true,
            freq: got.freq,
            level_db: -18.0,
        }
        .amplitude();
        let rms = (left
            .iter()
            .map(|&v| f64::from(v) * f64::from(v))
            .sum::<f64>()
            / left.len() as f64)
            .sqrt();
        let measured = frequency_of(&left, fs);
        assert!(
            (rms - level / 2.0f64.sqrt()).abs() / level < 0.02,
            "probe on {fs} Hz: rms {rms:.5}, expected {level:.5} / √2"
        );
        assert!(
            (measured - got.freq).abs() / got.freq < 0.002,
            "probe on {fs} Hz sounds like {measured:.2} Hz, asked for {:.2} Hz",
            got.freq
        );
    }
}

#[test]
fn octave_steps_double_and_halve_and_stop_at_the_limit() {
    use notchedmusic::dsp::pump::{MAX_PROBE_FREQ, MIN_PROBE_FREQ, Pump, octave, probe_limit};
    assert_eq!(octave(1000.0, 1, MAX_PROBE_FREQ), 2000.0);
    assert_eq!(octave(1000.0, -1, MAX_PROBE_FREQ), 500.0);
    assert_eq!(octave(1000.0, 3, MAX_PROBE_FREQ), 8000.0);
    assert_eq!(
        octave(15_000.0, 1, 22_050.0),
        22_050.0,
        "clamped, not aliased"
    );
    assert_eq!(octave(20.0, -2, MAX_PROBE_FREQ), 5.0);
    assert_eq!(octave(0.0, 1, MAX_PROBE_FREQ), MIN_PROBE_FREQ);

    // A pump steps relative to where it is now, and never leaves its band.
    let mut pump = Pump::new(8_000.0);
    let mut buf = vec![0.0f32; 512 * 2];
    pump.set_probe(1000.0, -18.0);
    for _ in 0..4 {
        pump.process(&mut buf, 512);
    }
    pump.shift_probe_octaves(1);
    for _ in 0..16 {
        pump.process(&mut buf, 512);
    }
    assert_eq!(pump.probe().freq, 2000.0);
    // Two more octaves would be 16 kHz on an 8 kHz card: it stops at the limit.
    pump.shift_probe_octaves(2);
    pump.shift_probe_octaves(2);
    assert!(
        pump.probe().freq <= probe_limit(8_000.0),
        "probe walked to {:.0} Hz",
        pump.probe().freq
    );
    pump.shift_probe_octaves(-12);
    for _ in 0..64 {
        pump.process(&mut buf, 512);
    }
    assert!(
        pump.probe().freq >= MIN_PROBE_FREQ,
        "probe walked below audibility: {:.1} Hz",
        pump.probe().freq
    );
    assert_eq!(
        pump.probe().level_db,
        -18.0,
        "octaves must not change the level"
    );
}

#[test]
fn the_probe_tone_ignores_the_player_and_the_filters() {
    use notchedmusic::audio::device::AudioCore;
    use notchedmusic::audio::ring::ring;
    use notchedmusic::dsp::pump::{ProbeSettings, Pump};
    let fs = FS;
    let (_writer, reader) = ring(4096, 2);
    // The writer is dropped: nothing is decoded, nothing is playing.
    let mut engine = EqEngine::new(fs, 2);
    let mut deep = Band::off();
    deep.enabled = true;
    deep.freq = 1000.0;
    deep.q = 8.0;
    deep.order = 4;
    engine
        .set_band(0, &deep)
        .expect("a 4x notch at 1 kHz is legal everywhere");
    let mut core = AudioCore::new(engine, Pump::new(fs), reader, 2, fs);
    core.set_probe(ProbeSettings {
        enabled: true,
        freq: 1000.0,
        level_db: -18.0,
    });

    // 1920 frames at 48 kHz is exactly four periods of 1 kHz: no leakage, and
    // the numbers below are the amplitudes themselves.
    let mut buf = vec![0.0f32; 1920 * 2];
    for _ in 0..8 {
        core.render(&mut buf, 1920);
    }
    let left: Vec<f32> = buf.iter().step_by(2).copied().collect();
    let stopped = amp_at(&left, 1000.0, fs);
    assert!(
        stopped > 0.11,
        "probe while stopped, behind a 4x notch on its own frequency: {stopped:.5}"
    );

    // The same core with the player switched on but nothing in the ring.
    core.set_active(true);
    for _ in 0..8 {
        core.render(&mut buf, 1920);
    }
    let left: Vec<f32> = buf.iter().step_by(2).copied().collect();
    let playing = amp_at(&left, 1000.0, fs);
    assert!(
        (playing - stopped).abs() < 0.005,
        "the tone changed when the player started: {stopped:.5} -> {playing:.5}"
    );

    // And a notch switched on *at* the tone's frequency afterwards: the tone is
    // mixed in behind the filters, so it stays where it was.
    let mut on = Band::off();
    on.enabled = true;
    on.freq = 1000.0;
    on.q = 12.0;
    on.order = 4;
    core.set_band(1, &on).expect("the second notch fits");
    for _ in 0..24 {
        core.render(&mut buf, 1920);
    }
    let left: Vec<f32> = buf.iter().step_by(2).copied().collect();
    let after = amp_at(&left, 1000.0, fs);
    assert!(
        (after - stopped).abs() < 0.005,
        "a notch at the probe's own frequency swallowed it: {stopped:.5} -> {after:.5}"
    );
    // The music path, in contrast, is silenced by that same notch: the same two
    // bands on a plain engine are 100 dB down at the tone's frequency.
    let mut check = EqEngine::new(fs, 2);
    check.set_band(0, &deep).expect("first notch");
    check.set_band(1, &on).expect("second notch");
    let music = check.response_db(1000.0);
    assert!(
        music < -100.0,
        "the filters themselves are only {music:.1} dB deep at 1 kHz"
    );
}

#[test]
fn a_hot_six_band_chain_stays_on_the_number_line() {
    // Crackling is usually a number leaving the sane range: a design that went
    // unstable, or six bands of boost that the output stage cannot carry.  The
    // most aggressive settings the app allows, driven with full-scale noise.
    for &fs in &[8_000.0f64, 44_100.0, 96_000.0] {
        let mut engine = EqEngine::new(fs, 2);
        let top = fs * 0.4;
        let settings = [
            (biquad::FilterKind::LowShelf, 40.0f64, 4.0f64, 12.0f64, 2),
            (biquad::FilterKind::HighShelf, top, 4.0, 12.0, 2),
            (biquad::FilterKind::Bell, 1_000.0, 12.0, 12.0, 1),
            (biquad::FilterKind::LowCut, 20.0, 0.707, 0.0, 4),
            (biquad::FilterKind::HighCut, top, 0.707, 0.0, 4),
            (
                biquad::FilterKind::Notch,
                (fs * 0.1).min(4_000.0),
                8.0,
                0.0,
                4,
            ),
        ];
        for (i, (kind, freq, q, gain, order)) in settings.iter().enumerate() {
            let mut band = Band::off();
            band.kind = *kind;
            band.freq = *freq;
            band.q = *q;
            band.gain_db = *gain;
            band.order = *order;
            band.enabled = true;
            engine
                .set_band(i, &band)
                .unwrap_or_else(|e| panic!("{kind:?} at {freq} Hz on {fs} Hz: {e:?}"));
        }
        assert!(
            engine.peak_boost_db() > 10.0,
            "six bands of +12 dB shelves report only {:.1} dB of boost",
            engine.peak_boost_db()
        );

        let mut state = 0x2545_f491_4f6c_dd1d_u64;
        let mut pump = notchedmusic::dsp::pump::Pump::new(fs);
        let mut worst_output = 0.0f32;
        for _ in 0..400 {
            let mut buf = vec![0.0f32; 128 * 2];
            for v in buf.iter_mut() {
                // xorshift: deterministic, full band, no NaN possible.
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                *v = (((state as i64 as f64) / (i64::MAX as f64)) * 0.9) as f32;
            }
            engine.process(&mut buf, 128);
            pump.process(&mut buf, 128);
            for &v in &buf {
                assert!(v.is_finite(), "engine produced {v} on {fs} Hz");
                worst_output = worst_output.max(v.abs());
            }
        }
        assert!(
            worst_output <= 1.001,
            "the level stage handed out {} on {fs} Hz: the sound card clips that",
            worst_output
        );
    }
}

#[test]
fn switching_a_big_boost_in_and_out_does_not_click() {
    // The user heard occasional crackles.  A live filter change is the one
    // place where the signal is allowed to change shape, so it gets a hard
    // bound: no jump anywhere near a click, and no NaN.
    let fs = FS;
    let mut engine = EqEngine::new(fs, 2);
    let mut shelf = Band::off();
    shelf.kind = biquad::FilterKind::LowShelf;
    shelf.freq = 200.0;
    shelf.q = 0.707;
    shelf.gain_db = 12.0;
    shelf.order = 2;
    engine
        .set_band(0, &shelf)
        .expect("a +12 dB low shelf at 200 Hz fits");

    let mut phase = 0.0f64;
    let mut worst_step = 0.0f32;
    let mut previous: Option<f32> = None;
    let chunk = 100usize;
    for block in 0..64 {
        if block == 20 || block == 44 {
            shelf.enabled = !shelf.enabled;
            engine.set_band(0, &shelf).expect("switching the shelf");
            assert!(engine.is_fading(), "the change was applied without a fade");
        }
        let mut buf = vec![0.0f32; chunk * 2];
        for f in 0..chunk {
            let s = (phase * std::f64::consts::TAU).sin() as f32;
            phase += 400.0 / fs;
            phase -= phase.floor();
            buf[f * 2] = 0.2 * s;
            buf[f * 2 + 1] = 0.2 * s;
        }
        engine.process(&mut buf, chunk);
        for &v in &buf {
            assert!(v.is_finite(), "filter switch produced {v}");
            if let Some(p) = previous {
                worst_step = worst_step.max((v - p).abs());
            }
            previous = Some(v);
        }
    }
    // A 400 Hz tone at 0.2 moves at most 2*0.2*sin(pi*400/48000) = 0.0105 per
    // frame; boosted +12 dB that is 0.042.  Anything close to a step of a
    // tenth is a click you can hear.
    assert!(
        worst_step < 0.09,
        "largest sample-to-sample jump during a shelf switch: {worst_step:.4}"
    );
}

// ------------------------------------------------------- the TMNMT shape ---

/// The band stop the TMNMT treatment asks for: fourth-order Butterworth, two
/// biquads, −3 dB at the octave-symmetric edges, full stop band.
#[test]
fn the_band_stop_is_deep_and_its_edges_are_where_the_octaves_say() {
    const CASES: [(f64, f64); 3] = [(1000.0, 0.5), (440.0, 0.25), (300.0, 1.5)];
    for &fs in &RATES {
        for (fc, bw) in CASES {
            let (lo, hi) = biquad::bandstop_edges(fc, bw);
            if hi >= fs * 0.5 {
                continue; // above Nyquist at this rate, nothing to check
            }
            let c = biquad::bandstop_sections(fc, bw, fs).expect("design");
            assert_eq!(c.len(), 2, "two cascaded biquads, not {}", c.len());
            // The edges are defined as the −3 dB points, so they have to measure
            // as such — that is the whole point of stating a bandwidth in octaves.
            for &f in &[lo, hi] {
                let d = biquad::cascade_response_db(&c, f, fs);
                assert!(
                    (d + 3.0103).abs() < 0.05,
                    "edge {f:.1} Hz of fc {fc} bw {bw} at {fs} Hz: {d:.3} dB"
                );
            }
            let deep = biquad::cascade_response_db(&c, fc, fs);
            // "Full damping": the stop band is silent, not merely shallow.  How
            // silent depends on how close the band sits to Nyquist — the bilinear
            // transform squeezes everything above fc together there — so the bar
            // is a floor, not the −200 dB the maths can reach in the middle.
            assert!(
                deep < -50.0,
                "stop band of fc {fc} bw {bw} at {fs} Hz only {deep:.1} dB"
            );
            // Full depth means the zeros sit exactly on the unit circle at the
            // centre frequency — minimal phase, no extra all-pass stage.
            for (i, sec) in c.iter().enumerate() {
                assert!(
                    (sec.b2 - sec.b0).abs() < 1e-12,
                    "section {i} is not zeroed at +-fc: b0 {} b2 {}",
                    sec.b0,
                    sec.b2
                );
            }
            // The edge has to be sharp: a twelfth of an octave outside it is
            // already below the −3 dB point, and half an octave out the music is
            // untouched again.  (The "24 dB per octave" in the specification is
            // the roll-off of the Butterworth prototype; a stop band this narrow
            // in hertz falls much faster than that.)
            let near = biquad::cascade_response_db(&c, lo / 2f64.powf(1.0 / 12.0), fs);
            assert!(
                near < -0.4 && near > -12.0,
                "a twelfth of an octave below the edge of fc {fc} bw {bw} at {fs}: {near:.2} dB"
            );
            let out_lo = biquad::cascade_response_db(&c, lo / 2f64.powf(0.5), fs);
            assert!(
                out_lo.abs() < 0.5,
                "half an octave below the edge: {out_lo:.2} dB — the rest of the music has to survive"
            );
            // And the passband has to stay out of the way of the music.
            let low = biquad::cascade_response_db(&c, (fc / 8.0).max(10.0), fs);
            let high = biquad::cascade_response_db(&c, (fc * 8.0).min(fs * 0.49), fs);
            assert!(
                low.abs() < 0.6 && high.abs() < 1.2,
                "passband of fc {fc} bw {bw} at {fs}: {low:.2} / {high:.2} dB"
            );
            let out_hi = biquad::cascade_response_db(&c, (hi * 2f64.powf(0.5)).min(fs * 0.47), fs);
            assert!(
                out_hi.abs() < 0.5,
                "half an octave above the edge: {out_hi:.2} dB"
            );
        }
    }
}

#[test]
fn the_band_stop_refuses_to_be_designed_without_a_bandwidth() {
    // Q is the wrong knob here; `design` has to say so rather than guess one.
    let e = biquad::design(FilterKind::BandStop, 1000.0, 48_000.0, 4.0, 0.0)
        .expect_err("no Q for a band stop");
    assert!(matches!(e, FilterError::NeedsBandwidth), "{e:?}");
    // Bandwidths outside a sane range are refused, not clamped into a click.
    assert!(biquad::bandstop_sections(1000.0, 0.01, 48_000.0).is_err());
    assert!(biquad::bandstop_sections(1000.0, 9.0, 48_000.0).is_err());
    // A stop band that would run past Nyquist is refused too.
    assert!(biquad::bandstop_sections(12_000.0, 1.0, 16_000.0).is_err());
}

#[test]
fn a_band_stop_band_in_the_engine_mutes_its_own_tone() {
    let mut band = Band {
        kind: FilterKind::BandStop,
        freq: 1000.0,
        bw_oct: 0.5,
        ..Band::off()
    };
    band.enabled = true;
    // The octave numbers are what the panel shows, so they have to agree with
    // the maths instead of being recomputed from a Q.
    assert!((band.bandwidth_octaves() - 0.5).abs() < 1e-12);
    let (lo, hi) = band.crossings(FS).expect("edges");
    assert!(
        (lo - 840.9).abs() < 1.0 && (hi - 1189.2).abs() < 1.0,
        "{lo} {hi}"
    );

    let mut engine = EqEngine::new(FS, 2);
    engine.set_band(0, &band).expect("accepted");
    assert!(
        engine.response_db(1000.0) < -80.0,
        "engine {}",
        engine.response_db(1000.0)
    );
    assert!(
        engine.response_db(400.0).abs() < 0.6,
        "engine {}",
        engine.response_db(400.0)
    );

    // And the audible result, not just the maths: a tone inside the band is
    // gone, one outside it is not touched.
    // One pass over the whole buffer: `process` takes frames, and a 12 000 frame
    // buffer handed 6000 of them leaves the second half untouched.
    let mut buf = tone(1000.0, 12_000, 0.3);
    engine.process(&mut buf, 12_000);
    let out = mono(&buf);
    // An exact number of periods, so the reading is the amplitude and not a
    // leak from whatever is next to it.
    let left = amp_at(&out[4800..11_999], 1000.0, FS);
    assert!(left < 0.0005, "tone inside the band survived: {left}");

    let mut buf = tone(400.0, 12_000, 0.3);
    engine.process(&mut buf, 12_000);
    let out = mono(&buf);
    let kept = amp_at(&out[4800..11_999], 400.0, FS);
    assert!((kept - 0.3).abs() < 0.01, "tone outside the band: {kept}");
}

#[test]
fn the_frequency_ceiling_of_a_band_stop_is_always_buildable() {
    // A band stop reaches above its centre, so its ceiling sits lower than the
    // engine's.  At that ceiling the design must still work at every rate —
    // otherwise a preset or a rate change could hand the engine a filter it
    // refuses, and that shows up as an error line instead of as sound.
    for fs in [
        8_000.0f64, 11_025.0, 22_050.0, 48_000.0, 96_000.0, 192_000.0,
    ] {
        let mut e = EqEngine::new(fs, 2);
        let limit = e.freq_limit();
        for bw in [0.25f64, 0.5, 1.0, 1.5, 3.0, 6.0] {
            let mut band = Band {
                kind: FilterKind::BandStop,
                freq: 30_000.0,
                bw_oct: bw,
                ..Band::off()
            };
            band.enabled = true;
            let cap = band.freq_ceiling(limit);
            assert!(cap <= limit, "ceiling {cap:.1} above the limit {limit:.1}");
            band.freq = cap;
            let (lo, hi) = biquad::bandstop_edges(cap, bw);
            assert!(
                hi < fs / 2.0,
                "bw {bw} at {fs} Hz: edge {hi:.1} reaches Nyquist"
            );
            assert!(
                band.coefs(fs).is_ok(),
                "band stop at its own ceiling {cap:.1} Hz (bw {bw}) on {fs} Hz was refused"
            );
            assert!(
                e.set_band(0, &band).is_ok(),
                "engine refused a band stop at its ceiling {cap:.1} Hz (bw {bw}) on {fs} Hz"
            );
            assert!(lo > 0.0 && lo < cap, "lower edge {lo:.1} outside the band");
        }
    }
}
