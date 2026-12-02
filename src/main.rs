// SPDX-License-Identifier: Apache-2.0
//! Command line front end.  With no special option it opens the window.

use std::path::PathBuf;
use std::process::ExitCode;

use notchedmusic::audio::device;
use notchedmusic::dsp::biquad;
use notchedmusic::player::Output;
use notchedmusic::presets;
use notchedmusic::{VERSION, dsp};

const USAGE: &str = "\
Notched Music — an MP3 player with six live filters

Usage:
  notched-music [options] [FILE or DIRECTORY ...]

Options:
  -p, --preset NAME        Preset to start with (default: last used, else
                           \"Notched Music\")
  -d, --device ID          Output device id (see --list-devices), or 'default'
  -r, --rate HZ            Requested output sample rate (default 48000)
      --buffer-ms MS       Hardware audio buffer: one sound-card callback
                           (default 20; smaller reacts faster, bigger survives
                           a busy machine)
      --no-sound           Start without opening an audio device
      --shot FILE          Save one rendered frame as PNG and exit (for docs)
      --size WxH           Start with this window size (minimum 520x400)
      --list-devices       Print the output devices and exit
      --list-presets       Print the known presets and exit
      --selftest           Check the DSP against analytic references and exit
      --report             Print measured filter depths and widths, then exit
  -h, --help               Show this text
  -V, --version            Show the version

Environment:
  NM_TEST_MUSIK            Folder used by the test suite
  NM_PRESET_PATH           Extra folders to read presets from
  NM_NO_SOUND              Same as --no-sound

Files may be dropped into the window; the six filters run while playing.
A probe tone works on its own, also while nothing is playing.
";

struct Options {
    paths: Vec<PathBuf>,
    preset: Option<String>,
    device: Option<String>,
    rate: u32,
    buffer_ms: u32,
    no_sound: bool,
    shot: Option<PathBuf>,
    size: Option<[f32; 2]>,
    list_devices: bool,
    list_presets: bool,
    selftest: bool,
    report: bool,
    help: bool,
    version: bool,
}

fn parse_args<I: Iterator<Item = String>>(mut it: I) -> Result<Options, String> {
    let mut o = Options {
        paths: Vec::new(),
        preset: None,
        device: None,
        rate: 48000,
        buffer_ms: 0,
        no_sound: false,
        shot: None,
        size: None,
        list_devices: false,
        list_presets: false,
        selftest: false,
        report: false,
        help: false,
        version: false,
    };
    while let Some(a) = it.next() {
        match a.as_str() {
            "-h" | "--help" => o.help = true,
            "-V" | "--version" => o.version = true,
            "--no-sound" => o.no_sound = true,
            "--shot" => {
                o.shot = Some(PathBuf::from(it.next().ok_or("--shot needs a file name")?));
            }
            "--size" => {
                let v = it.next().ok_or("--size needs WIDTHxHEIGHT, e.g. 800x600")?;
                let (w, h) = v
                    .split_once(['x', 'X', '\u{d7}'])
                    .ok_or("--size needs WIDTHxHEIGHT, e.g. 800x600")?;
                let w: f32 = w
                    .trim()
                    .parse()
                    .map_err(|_| format!("bad width in --size: {v}"))?;
                let h: f32 = h
                    .trim()
                    .parse()
                    .map_err(|_| format!("bad height in --size: {v}"))?;
                if !(320.0..=7680.0).contains(&w) || !(240.0..=4320.0).contains(&h) {
                    return Err(format!("--size out of range: {v}"));
                }
                o.size = Some([w, h]);
            }
            "--list-devices" => o.list_devices = true,
            "--list-presets" => o.list_presets = true,
            "--selftest" => o.selftest = true,
            "--report" => o.report = true,
            "--buffer-ms" => {
                let v = it.next().ok_or("--buffer-ms needs a number")?;
                o.buffer_ms = v
                    .parse()
                    .map_err(|_| format!("--buffer-ms: not a number: {v}"))?;
                if o.buffer_ms > notchedmusic::audio::device::MAX_BUFFER_MS {
                    return Err(format!("--buffer-ms out of range: {v}"));
                }
            }
            "-p" | "--preset" => {
                o.preset = Some(it.next().ok_or("--preset needs a name")?);
            }
            "-d" | "--device" => {
                let v = it.next().ok_or("--device needs an id")?;
                o.device = if v == "default" { None } else { Some(v) };
            }
            "-r" | "--rate" => {
                let v = it.next().ok_or("--rate needs a number")?;
                o.rate = v
                    .parse()
                    .map_err(|_| format!("--rate: not a number: {v}"))?;
                if !(8000..=192000).contains(&o.rate) {
                    return Err(format!("--rate out of range: {}", o.rate));
                }
            }
            other => {
                if let Some(rest) = other.strip_prefix("--preset=") {
                    o.preset = Some(rest.to_string());
                } else if let Some(rest) = other.strip_prefix("--device=") {
                    o.device = if rest == "default" {
                        None
                    } else {
                        Some(rest.to_string())
                    };
                } else if let Some(rest) = other.strip_prefix("--rate=") {
                    o.rate = rest
                        .parse()
                        .map_err(|_| format!("--rate: not a number: {rest}"))?;
                } else if let Some(rest) = other.strip_prefix("--buffer-ms=") {
                    o.buffer_ms = rest
                        .parse()
                        .map_err(|_| format!("--buffer-ms: not a number: {rest}"))?;
                } else if other.starts_with('-') && other != "-" {
                    return Err(format!("unknown option: {other}"));
                } else {
                    o.paths.push(PathBuf::from(other));
                }
            }
        }
    }
    Ok(o)
}

fn main() -> ExitCode {
    let opts = match parse_args(std::env::args().skip(1)) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("notched-music: {e}");
            eprintln!("try `notched-music --help`");
            return ExitCode::from(2);
        }
    };

    if opts.help {
        print!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    if opts.version {
        println!("notched-music {VERSION}");
        return ExitCode::SUCCESS;
    }
    if opts.list_devices {
        println!("backend: {}", device::backend_name());
        match device::default_device_name() {
            Some(n) => println!("default: {n}"),
            None => println!("default: (none)"),
        }
        for d in device::list_devices() {
            let rates = d
                .rates
                .iter()
                .map(|r| r.to_string())
                .collect::<Vec<_>>()
                .join(", ");
            println!(
                "{}  [{}]  {} ch, rates: {}{}",
                d.id,
                d.name,
                d.max_channels,
                rates,
                if d.is_default { "  <- default" } else { "" },
            );
        }
        return ExitCode::SUCCESS;
    }
    if opts.list_presets {
        for info in presets::load_all() {
            let where_ = match &info.path {
                Some(p) => p.display().to_string(),
                None => "built-in".to_string(),
            };
            println!("{:<28} {}", info.preset.name, where_);
        }
        return ExitCode::SUCCESS;
    }
    if opts.selftest {
        return match selftest() {
            Ok(()) => {
                println!("selftest: OK");
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("selftest: FAILED — {e}");
                ExitCode::from(1)
            }
        };
    }

    if opts.report {
        report();
        return ExitCode::SUCCESS;
    }

    let mut output = Output {
        device_id: opts.device.clone(),
        rate: opts.rate,
        silent: opts.no_sound,
        buffer_ms: opts.buffer_ms,
    };
    if std::env::var("NM_NO_SOUND").is_ok() {
        output.silent = true;
    }
    // The window takes over from here.
    notchedmusic::gui::run(
        opts.paths,
        opts.preset,
        output,
        opts.no_sound,
        opts.shot,
        opts.size,
    )
}

/// Analytic checks of the whole DSP path, usable in CI and on a machine without
/// sound.  Everything is arithmetic, so it runs in milliseconds.
fn selftest() -> Result<(), String> {
    // 1. A notch must be inaudible at its own frequency.
    let n = biquad::notch(1000.0, 48000.0, 8.0).map_err(|e| e.to_string())?;
    let deep = n.response_db(1000.0, 48000.0);
    if deep > -100.0 {
        return Err(format!("notch at f0 only {deep:.1} dB deep"));
    }
    // 2. ... and practically flat one octave away (a Q of 8 still leaves 0.03 dB
    // of ripple there because of the bilinear warp, so the limit is 0.05 dB).
    let off = n
        .response_db(500.0, 48000.0)
        .abs()
        .max(n.response_db(2000.0, 48000.0).abs());
    if off > 0.05 {
        return Err(format!("notch not flat away from f0: {off:.3} dB"));
    }
    // 3. A bell must hit its gain exactly at f0.
    let b = biquad::bell(3000.0, 48000.0, 2.0, -12.0).map_err(|e| e.to_string())?;
    let gain = b.response_db(3000.0, 48000.0);
    if (gain + 12.0).abs() > 0.01 {
        return Err(format!("bell gain at f0 = {gain:.3} dB, expected -12"));
    }
    // 4. Cascade of two identical notches is twice as deep.
    let both = biquad::cascade_response_db(&[n, n], 1000.0, 48000.0);
    if (both - 2.0 * deep).abs() > 0.01 {
        return Err(format!("cascade depth {both:.2} != 2 * {deep:.2}"));
    }
    // 5. The chain must behave exactly like the cascade of its sections.  Two
    //    channels carry the same tone, interleaved, which is what the audio
    //    callback really feeds it.
    let frames = 2048usize;
    let mut chain = dsp::Chain::new(2);
    chain.set_section(0, n, 0);
    chain.set_section(1, b, 0);
    chain.set_section(2, biquad::Coefs::IDENTITY, 0);
    let mono: Vec<f32> = (0..frames)
        .map(|i| ((i as f64 * 2.0 * std::f64::consts::PI * 1000.0 / 48000.0).sin()) as f32)
        .collect();
    let mut reference = mono.clone();
    for c in [n, b] {
        apply_direct(c, &mut reference);
    }
    let mut x = vec![0.0f32; frames * 2];
    for k in 0..frames {
        x[2 * k] = mono[k];
        x[2 * k + 1] = mono[k];
    }
    chain.process(&mut x, frames);
    let mut worst = 0.0f32;
    for k in 512..frames {
        worst = worst.max((x[2 * k] - reference[k]).abs());
        worst = worst.max((x[2 * k + 1] - reference[k]).abs());
    }
    if worst > 1e-5 {
        return Err(format!("chain differs from direct cascade by {worst:e}"));
    }
    // 6. Switching between two very different filters has to be spread over the
    //    fade instead of happening at once.  A plain sample-to-sample difference
    //    is useless here (white noise alone steps by ~2) and so is a linear ramp
    //    expectation (mixing two decorrelated IIR paths dips in the middle), so
    //    the test looks at how much of the level change is already done 288
    //    frames after the switch: a hard switch is through, a crossfade is not,
    //    and a longer crossfade is slower still.
    let bell_up = biquad::bell(4000.0, 48000.0, 2.0, 18.0).unwrap();
    let notch_deep = biquad::notch(4000.0, 48000.0, 2.8).unwrap();
    let noise: Vec<f32> = (0..8192)
        .map(|i| {
            let t = i as f64;
            (((t * 12.9898).sin() * 43758.5453).fract() * 2.0 - 1.0) as f32
        })
        .collect();
    let envelope = |buf: &[f32]| -> Vec<f32> {
        let window = 16usize;
        let mut env = Vec::with_capacity(buf.len());
        let mut sum = 0.0f32;
        for (i, v) in buf.iter().enumerate() {
            sum += v.abs();
            if i >= window {
                sum -= buf[i - window].abs();
            }
            env.push(sum / (i + 1).min(window) as f32);
        }
        env
    };
    let mean = |v: &[f32]| -> f32 { v.iter().sum::<f32>() / v.len() as f32 };
    let run = |fade: i64| -> Vec<f32> {
        let mut chain = dsp::Chain::new(1);
        chain.set_section(0, bell_up, 0);
        let mut buf = noise.clone();
        chain.process(&mut buf[..4096], 4096);
        chain.set_section(0, notch_deep, fade);
        chain.process(&mut buf[4096..], 4096);
        buf
    };
    let progress_at = |fade: i64, after: usize| -> f64 {
        let buf = run(fade);
        let e = envelope(&buf);
        let before = mean(&e[3900..4096]);
        let settled = mean(&e[6000..7000]);
        let drop = before - settled;
        if drop.abs() < 0.3 {
            return -99.0;
        }
        ((before - mean(&e[4096..4096 + after])) / drop) as f64
    };
    let peak = run(288).iter().fold(0.0f32, |m, v| m.max(v.abs()));
    if !(peak.is_finite() && peak < 50.0) {
        return Err(format!("crossfade let the signal blow up to {peak}"));
    }
    let hard = progress_at(0, 288);
    let short = progress_at(288, 288);
    let long = progress_at(1024, 288);
    if hard < -90.0 {
        return Err("the crossfade test cannot see the level change".into());
    }
    if hard < 0.9 {
        return Err(format!(
            "a hard switch only moved {hard:.2} — test is blind"
        ));
    }
    if short > 0.8 {
        return Err(format!(
            "after 288 of 288 fade frames {:.0}% is already done — that is a click",
            100.0 * short
        ));
    }
    if long > short {
        return Err(format!(
            "a longer fade ({long:.2}) moved faster than a short one ({short:.2})"
        ));
    }
    // 7. Soft clip keeps the signal inside [-1, 1] but leaves quiet audio alone.
    use dsp::pump::softclip;
    if (softclip(0.3, 0.92) - 0.3).abs() > 1e-6 {
        return Err("softclip changed a signal below the knee".into());
    }
    for &v in &[1.0f64, 3.0, 100.0, -2.5] {
        let c = softclip(v, 0.92).abs();
        if c > 1.0 + 1e-6 {
            return Err(format!("softclip({v}) = {c} outside [-1,1]"));
        }
    }
    // 8. Resampling must preserve a tone and must not alias.  Both checks go
    //    44.1 kHz -> 48 kHz, so the anti-alias filter is built for the *lower*
    //    input rate: a 26 kHz input tone lies above the output Nyquist and has
    //    to disappear instead of folding down to 6 kHz.
    let f_in = 44_100.0f64;
    let f_out = 48_000.0f64;
    let f = 3000.0f64;
    let n_frames = 32768usize;
    let tau = std::f64::consts::PI * 2.0;
    let tone: Vec<f32> = (0..n_frames)
        .map(|i| (i as f64 * f * tau / f_in).sin() as f32)
        .collect();
    let out = dsp::resample::Resampler::process_all(&tone, n_frames, 1, f_in, f_out)
        .map_err(|e| e.to_string())?;
    if (out.len() as f64 - n_frames as f64 * f_out / f_in).abs() > 0.02 * n_frames as f64 {
        return Err(format!(
            "44.1k->48k produced {} frames instead of about {}",
            out.len(),
            (n_frames as f64 * f_out / f_in) as usize
        ));
    }
    let amp = tone_amplitude(&out[out.len() / 2..], f_out, f);
    if (amp - 1.0).abs() > 0.005 {
        return Err(format!(
            "44.1k->48k changed a 3 kHz tone to {amp:.4} amplitude"
        ));
    }
    let hi: Vec<f32> = (0..n_frames)
        .map(|i| (i as f64 * 26_000.0 * tau / f_in).sin() as f32)
        .collect();
    let down = dsp::resample::Resampler::process_all(&hi, n_frames, 1, f_in, f_out)
        .map_err(|e| e.to_string())?;
    let leaked = tone_amplitude(&down[down.len() / 2..], f_out, 6000.0);
    if leaked > 0.001 {
        return Err(format!(
            "aliasing: 26 kHz at 44.1 kHz leaks to 6 kHz at 48 kHz at {leaked:.5}"
        ));
    }
    // And the way down: 48 kHz -> 44.1 kHz must keep a 3 kHz tone and throw away
    // everything above 22 kHz.
    let tone48: Vec<f32> = (0..n_frames)
        .map(|i| (i as f64 * f * tau / f_out).sin() as f32)
        .collect();
    let down2 = dsp::resample::Resampler::process_all(&tone48, n_frames, 1, f_out, f_in)
        .map_err(|e| e.to_string())?;
    let amp2 = tone_amplitude(&down2[down2.len() / 2..], f_in, f);
    if (amp2 - 1.0).abs() > 0.005 {
        return Err(format!(
            "48k->44.1k changed a 3 kHz tone to {amp2:.4} amplitude"
        ));
    }
    // 9. The engine must refuse nonsense instead of going unstable.
    let mut eng = dsp::EqEngine::new(48000.0, 2);
    let bad = dsp::Band {
        freq: 1000.0,
        q: 1e9,
        ..dsp::Band::default()
    };
    if eng.set_band(0, &bad).is_ok() {
        return Err("engine accepted Q = 1e9".into());
    }

    // 10. Every shape has to sit on the frequency the panel shows it at, at
    //     every rate a card can be talked into: 8 kHz as much as 192 kHz.  This
    //     is the check that catches a filter that EQs the wrong note.
    const RATES: [f64; 10] = [
        8_000.0, 11_025.0, 16_000.0, 22_050.0, 32_000.0, 44_100.0, 48_000.0, 88_200.0, 96_000.0,
        192_000.0,
    ];
    for fs in RATES {
        let f0 = (fs * 0.2).clamp(30.0, 8_000.0);
        let n = biquad::notch(f0, fs, 8.0).map_err(|e| format!("{fs} Hz notch: {e}"))?;
        let deep = n.response_db(f0, fs);
        if deep > -100.0 {
            return Err(format!(
                "notch at {f0:.0} Hz on {fs} Hz only {deep:.1} dB deep"
            ));
        }
        for (name, c) in [
            (
                "low cut",
                biquad::lowcut(f0, fs, 0.707).map_err(|e| format!("{fs} Hz low cut: {e}"))?,
            ),
            (
                "high cut",
                biquad::highcut(f0, fs, 0.707).map_err(|e| format!("{fs} Hz high cut: {e}"))?,
            ),
        ] {
            let at = c.response_db(f0, fs);
            if (at + 3.0103).abs() > 0.05 {
                return Err(format!(
                    "{name} at {f0:.0} Hz on {fs} Hz: {at:+.2} dB at f0, want -3.01"
                ));
            }
        }
        for (name, low) in [("low shelf", true), ("high shelf", false)] {
            let c = if low {
                biquad::lowshelf(f0, fs, 0.707, 9.0)
            } else {
                biquad::highshelf(f0, fs, 0.707, 9.0)
            }
            .map_err(|e| format!("{fs} Hz {name}: {e}"))?;
            let at = c.response_db(f0, fs);
            if (at - 4.5).abs() > 0.05 {
                return Err(format!(
                    "{name} at {f0:.0} Hz on {fs} Hz: {at:+.2} dB at f0, want half of +9 dB"
                ));
            }
            let boost_f = (f0 / 8.0).max(10.0);
            let flat_f = (f0 * 8.0).min(fs * 0.49);
            let (boost, flat) = if low {
                (c.response_db(boost_f, fs), c.response_db(flat_f, fs))
            } else {
                (c.response_db(flat_f, fs), c.response_db(boost_f, fs))
            };
            if boost < 8.4 {
                return Err(format!(
                    "{name} at {f0:.0} Hz on {fs} Hz only {boost:+.2} dB deep in the boosted band"
                ));
            }
            if flat.abs() > 0.35 {
                return Err(format!(
                    "{name} at {f0:.0} Hz on {fs} Hz: {flat:+.2} dB on the flat side"
                ));
            }
        }
        let bell = biquad::bell(f0, fs, 2.0, -6.0).map_err(|e| format!("{fs} Hz bell: {e}"))?;
        let at = bell.response_db(f0, fs);
        if (at + 6.0).abs() > 0.05 {
            return Err(format!(
                "bell at {f0:.0} Hz on {fs} Hz: {at:+.2} dB at f0, want -6"
            ));
        }
    }

    // 11. The probe tone must play the frequency the panel shows, at every rate,
    //     and must never be asked for above Nyquist.  One second of samples per
    //     rate puts the tone exactly on a analysis bin, so the measurement below
    //     is the amplitude, not an estimate.
    use notchedmusic::dsp::pump::{self, ProbeSettings, Pump};
    for fs in RATES {
        let limit = pump::probe_limit(fs);
        if !(limit < fs * 0.5 && limit >= 1.0) {
            return Err(format!(
                "probe limit {limit:.1} Hz on {fs} Hz reaches Nyquist"
            ));
        }
        // An integer number of hertz: one second of samples then puts the tone
        // exactly on an analysis bin.  Never above what the pump allows.
        let want = (fs * 0.2).floor().min(pump::probe_limit(fs).floor());
        let mut pmp = Pump::new(fs);
        pmp.set_probe(want, -18.0);
        let got = pmp.probe();
        if (got.freq - want).abs() > 1e-9 {
            return Err(format!(
                "probe on {fs} Hz: panel says {:.1} Hz, asked for {want:.1}",
                got.freq
            ));
        }
        let frames = fs as usize;
        let mut buf = vec![0.0f32; frames * 2];
        // The level stage needs its ramp, and the buffer starts empty because
        // the tone is mixed into whatever the decoder handed over.
        for _ in 0..3 {
            buf.iter_mut().for_each(|v| *v = 0.0);
            pmp.process(&mut buf, frames);
        }
        let left: Vec<f32> = buf.iter().step_by(2).copied().collect();
        let level = ProbeSettings {
            enabled: true,
            freq: got.freq,
            level_db: -18.0,
        }
        .amplitude();
        let at = tone_amplitude(&left, fs, want);
        if (at - level).abs() > 0.01 * level {
            return Err(format!(
                "probe on {fs} Hz measures {at:.5} amplitude at {want:.0} Hz, asked for {level:.5}"
            ));
        }
        let other = tone_amplitude(&left, fs, want * 1.5);
        if other > 0.02 * level {
            return Err(format!(
                "probe on {fs} Hz also plays at {:.0} Hz ({other:.5})",
                want * 1.5
            ));
        }
        // Too high a request is clamped to just under Nyquist, not aliased.  A
        // fresh pump, because a running tone glides to its new frequency.
        let mut high = Pump::new(fs);
        high.set_probe(fs * 0.9, -18.0);
        if (high.probe().freq - limit).abs() > 1e-9 {
            return Err(format!(
                "a {:.0} Hz probe request on {fs} Hz became {:.1} Hz, limit is {limit:.1}",
                fs * 0.9,
                high.probe().freq
            ));
        }
        // And the octave buttons: doubling, halving, and stopping at the limit.
        let up = pump::octave(1000.0, 1, limit);
        let down = pump::octave(1000.0, -1, limit);
        if (up - 2000.0).abs() > 1e-9 || (down - 500.0).abs() > 1e-9 {
            return Err(format!("octave buttons on {fs} Hz: {up:.1} / {down:.1} Hz"));
        }
        if pump::octave(15_000.0, 1, 22_050.0) > 22_050.0 {
            return Err("an octave step can go past the limit".into());
        }
    }

    // 12. The probe has to work without the player and without the filters.
    let fs = 48_000.0f64;
    let (_w, reader) = notchedmusic::audio::ring::ring(4096, 2);
    let mut engine = dsp::EqEngine::new(fs, 2);
    let mut at_tone = dsp::Band::off();
    at_tone.enabled = true;
    at_tone.freq = 1000.0;
    at_tone.q = 8.0;
    at_tone.order = 4;
    engine.set_band(0, &at_tone).map_err(|e| e.to_string())?;
    let mut core =
        notchedmusic::audio::device::AudioCore::new(engine, Pump::new(fs), reader, 2, fs);
    core.set_probe(ProbeSettings {
        enabled: true,
        freq: 1000.0,
        level_db: -18.0,
    });
    core.set_active(false);
    let mut buf = vec![0.0f32; 1920 * 2];
    for _ in 0..8 {
        core.render(&mut buf, 1920);
    }
    let left: Vec<f32> = buf.iter().step_by(2).copied().collect();
    let stopped = tone_amplitude(&left, fs, 1000.0);
    if stopped < 0.11 {
        return Err(format!(
            "probe with the player stopped: {stopped:.5} at 1 kHz"
        ));
    }
    core.set_active(true);
    for _ in 0..8 {
        core.render(&mut buf, 1920);
    }
    let left: Vec<f32> = buf.iter().step_by(2).copied().collect();
    if (tone_amplitude(&left, fs, 1000.0) - stopped).abs() > 0.005 {
        return Err("the probe tone changed when the player started".into());
    }
    let mut second = dsp::Band::off();
    second.enabled = true;
    second.freq = 1000.0;
    second.q = 12.0;
    second.order = 4;
    core.set_band(1, &second).map_err(|e| e.to_string())?;
    for _ in 0..24 {
        core.render(&mut buf, 1920);
    }
    let left: Vec<f32> = buf.iter().step_by(2).copied().collect();
    let after = tone_amplitude(&left, fs, 1000.0);
    if (after - stopped).abs() > 0.005 {
        return Err(format!(
            "a notch at the tone's own frequency moved the tone to {after:.5}"
        ));
    }
    let mut check = dsp::EqEngine::new(fs, 2);
    check.set_band(0, &at_tone).map_err(|e| e.to_string())?;
    check.set_band(1, &second).map_err(|e| e.to_string())?;
    if check.response_db(1000.0) > -100.0 {
        return Err("the filters themselves are not deep at 1 kHz".into());
    }

    // 13. Dropouts have to be reported honestly: the empty blocks before audio
    //     starts are a cold start, an empty block in the middle of a stream is
    //     the hole people actually hear.
    let (mut w, reader) = notchedmusic::audio::ring::ring(2048, 2);
    let mut core = notchedmusic::audio::device::AudioCore::new(
        dsp::EqEngine::new(fs, 2),
        Pump::new(fs),
        reader,
        2,
        fs,
    );
    core.set_active(true);
    let mut out = vec![0.0f32; 256 * 2];
    for _ in 0..8 {
        core.render(&mut out, 256);
    }
    if core
        .counters
        .underruns
        .load(std::sync::atomic::Ordering::Relaxed)
        != 0
    {
        return Err("a cold start was counted as a dropout".into());
    }
    w.write(&vec![0.2f32; 512 * 2], 512);
    for _ in 0..16 {
        core.render(&mut out, 256);
    }
    if core
        .counters
        .underruns
        .load(std::sync::atomic::Ordering::Relaxed)
        == 0
    {
        return Err("a stream that ran dry during playback was not counted".into());
    }

    // 14. The band stop the TMNMT treatment is built on: −3 dB exactly at the two
    //     octave-symmetric edges, silent in its own middle, and the music half an
    //     octave outside the band left alone.
    for fs in RATES {
        for (fc, bw) in [(1000.0f64, 0.5f64), (440.0, 1.0)] {
            let (lo, hi) = biquad::bandstop_edges(fc, bw);
            if hi >= fs * 0.5 {
                continue; // no room for this band at this rate
            }
            let c = biquad::bandstop_sections(fc, bw, fs)
                .map_err(|e| format!("{fs} Hz band stop: {e}"))?;
            if c.len() != 2 {
                return Err(format!(
                    "band stop at {fc} Hz is {} sections, want two cascaded biquads",
                    c.len()
                ));
            }
            for &f in &[lo, hi] {
                let d = biquad::cascade_response_db(&c, f, fs);
                if (d + 3.0103).abs() > 0.05 {
                    return Err(format!(
                        "band stop fc {fc} bw {bw} at {fs} Hz: {d:+.2} dB at the {f:.1} Hz edge, want −3.01"
                    ));
                }
            }
            let middle = biquad::cascade_response_db(&c, fc, fs);
            if middle > -50.0 {
                return Err(format!(
                    "band stop fc {fc} bw {bw} at {fs} Hz only {middle:.1} dB in its own middle"
                ));
            }
            for (what, f) in [("below", lo / 2f64.sqrt()), ("above", hi * 2f64.sqrt())] {
                if f < fs * 0.5 {
                    let d = biquad::cascade_response_db(&c, f, fs);
                    if d.abs() > 0.5 {
                        return Err(format!(
                            "band stop fc {fc} bw {bw} at {fs} Hz: {d:+.2} dB half an octave {what}"
                        ));
                    }
                }
            }
        }
    }
    Ok(())
}

/// Direct form II transverse, one section, for the reference path.
fn apply_direct(c: biquad::Coefs, buf: &mut [f32]) {
    let mut st = [0.0f64; 4];
    let c5 = c.as_array();
    for v in buf.iter_mut() {
        let x = *v as f64;
        let y = c5[0] * x + st[0];
        st[0] = c5[1] * x - c5[3] * y + st[1];
        st[1] = c5[2] * x - c5[4] * y;
        *v = y as f32;
    }
}

/// Amplitude of a known tone in the tail of a signal (Goertzel, normalised).
fn tone_amplitude(samples: &[f32], rate: f64, freq: f64) -> f64 {
    let n = samples.len();
    if n < 64 {
        return 0.0;
    }
    let w = 2.0 * std::f64::consts::PI * freq / rate;
    let (mut re, mut im) = (0.0f64, 0.0f64);
    for (i, s) in samples.iter().enumerate() {
        let a = w * i as f64;
        re += *s as f64 * a.cos();
        im -= *s as f64 * a.sin();
    }
    2.0 * (re * re + im * im).sqrt() / n as f64
}

/// Measured numbers for the documentation: how deep a notch gets per order, how
/// wide it is per Q and whether a bell hits the gain it was given.
fn report() {
    const FS: f64 = 48_000.0;

    /// Below about -300 dB the number is a perfect zero in disguise.
    fn depth(db: f64) -> String {
        if db == f64::NEG_INFINITY || db < -300.0 {
            "  < -300".to_string()
        } else {
            format!("{:>8.1}", db)
        }
    }

    println!("Notch at 2000 Hz, Q 1 — depth and width by order");
    println!("{:>6}  {:>10}  {:>18}", "order", "depth", "width (-3 dB)");
    for order in 1..=notchedmusic::dsp::MAX_ORDER {
        let mut band = notchedmusic::dsp::Band::off();
        band.kind = biquad::FilterKind::Notch;
        band.freq = 2000.0;
        band.q = 1.0;
        band.order = order;
        band.enabled = true;
        let d = band.response_db(2000.0, FS);
        let width =
            biquad::crossings_db(&band.coefs(FS).unwrap(), FS, -3.0, 2000.0, 20.0, FS * 0.45);
        let w = match width {
            Some((lo, hi)) => format!("{:.0} … {:.0} Hz", lo, hi),
            None => "n/a".to_string(),
        };
        println!("{:>6}  {} dB  {:>18}", order, depth(d), w);
    }

    println!();
    println!("Notch at 4000 Hz, order 1 — width by Q");
    println!("{:>4}  {:>10}  {:>18}", "Q", "depth", "width (-3 dB)");
    for q in [1.0, 2.0, 2.8, 4.0, 8.0, 16.0] {
        let mut band = notchedmusic::dsp::Band::off();
        band.kind = biquad::FilterKind::Notch;
        band.freq = 4000.0;
        band.q = q;
        band.order = 1;
        band.enabled = true;
        let d = band.response_db(4000.0, FS);
        let width =
            biquad::crossings_db(&band.coefs(FS).unwrap(), FS, -3.0, 4000.0, 20.0, FS * 0.45);
        let w = match width {
            Some((lo, hi)) => format!("{:.0} … {:.0} Hz", lo, hi),
            None => "n/a".to_string(),
        };
        println!("{:>4}  {} dB  {:>18}", q, depth(d), w);
    }

    println!();
    println!("Bell at 1000 Hz, Q 1 — does it reach the asked-for gain?");
    println!("{:>9}  {:>10}", "asked", "measured");
    for gain in [-24.0, -12.0, -6.0, -3.0, 3.0, 6.0, 12.0] {
        let mut band = notchedmusic::dsp::Band::off();
        band.kind = biquad::FilterKind::Bell;
        band.freq = 1000.0;
        band.q = 1.0;
        band.order = 1;
        band.gain_db = gain;
        band.enabled = true;
        println!("{:>7.1} dB  {:>8.2} dB", gain, band.response_db(1000.0, FS));
    }

    println!();
    println!("Seven shapes at the rates a card can be set to — each at its own frequency");
    println!(
        "{:>8}  {:>7}  {:>9}  {:>10}  {:>11}  {:>10}  {:>10}",
        "rate", "f0", "notch", "cut at f0", "shelf at f0", "stop at fc", "probe max"
    );
    for fs in [
        8_000.0f64, 16_000.0, 22_050.0, 44_100.0, 48_000.0, 96_000.0, 192_000.0,
    ] {
        let f0 = (fs * 0.2).clamp(30.0, 8_000.0);
        let n = biquad::notch(f0, fs, 8.0).unwrap();
        let lc = biquad::lowcut(f0, fs, 0.707).unwrap();
        let hc = biquad::highcut(f0, fs, 0.707).unwrap();
        let ls = biquad::lowshelf(f0, fs, 0.707, 9.0).unwrap();
        let hs = biquad::highshelf(f0, fs, 0.707, 9.0).unwrap();
        let stop = biquad::bandstop_sections(f0, 0.5, fs).unwrap();
        println!(
            "{:>8.0}  {:>7.0}  {:>9}  {:>10.2}  {:>11.2}  {:>10}  {:>10.0}",
            fs,
            f0,
            depth(n.response_db(f0, fs)),
            lc.response_db(f0, fs).max(hc.response_db(f0, fs)),
            ls.response_db(f0, fs).max(hs.response_db(f0, fs)),
            depth(biquad::cascade_response_db(&stop, f0, fs)),
            notchedmusic::dsp::pump::probe_limit(fs)
        );
    }

    println!();
    println!("Band stop for TMNMT — centre 1000 Hz, bandwidth given in octaves");
    println!(
        "{:>9}  {:>9}  {:>9}  {:>10}  {:>12}",
        "bw (oct)", "−3 dB lo", "−3 dB hi", "at centre", "½ oct outside"
    );
    for bw in [0.25f64, 0.5, 1.0, 1.5] {
        let c = biquad::bandstop_sections(1000.0, bw, FS).unwrap();
        let (lo, hi) = biquad::bandstop_edges(1000.0, bw);
        println!(
            "{:>9.2}  {:>9.1}  {:>9.1}  {:>10}  {:>12.2}",
            bw,
            lo,
            hi,
            depth(biquad::cascade_response_db(&c, 1000.0, FS)),
            biquad::cascade_response_db(&c, lo / 2f64.sqrt(), FS).max(biquad::cascade_response_db(
                &c,
                hi * 2f64.sqrt(),
                FS
            ))
        );
    }

    println!();
    println!("Six filters in series (the whole chain, not one after another)");
    let mut engine = notchedmusic::dsp::EqEngine::new(FS, 2);
    let mut a = notchedmusic::dsp::Band::off();
    a.kind = biquad::FilterKind::Notch;
    a.freq = 4000.0;
    a.q = 2.8;
    a.enabled = true;
    let mut b = notchedmusic::dsp::Band::off();
    b.kind = biquad::FilterKind::Bell;
    b.freq = 120.0;
    b.q = 0.7;
    b.gain_db = -6.0;
    b.enabled = true;
    let mut c = notchedmusic::dsp::Band::off();
    c.kind = biquad::FilterKind::Notch;
    c.freq = 12_000.0;
    c.q = 4.0;
    c.enabled = true;
    engine.set_band(0, &a).unwrap();
    engine.set_band(1, &b).unwrap();
    engine.set_band(2, &c).unwrap();
    let mut d = notchedmusic::dsp::Band::off();
    d.kind = biquad::FilterKind::LowCut;
    d.freq = 40.0;
    d.q = 0.707;
    d.enabled = true;
    let mut e = notchedmusic::dsp::Band::off();
    e.kind = biquad::FilterKind::HighShelf;
    e.freq = 8_000.0;
    e.q = 0.707;
    e.gain_db = 3.0;
    e.enabled = true;
    let mut g = notchedmusic::dsp::Band::off();
    g.kind = biquad::FilterKind::HighCut;
    g.freq = 18_000.0;
    g.q = 0.707;
    g.enabled = true;
    engine.set_band(3, &d).unwrap();
    engine.set_band(4, &e).unwrap();
    engine.set_band(5, &g).unwrap();
    for f in [40.0, 120.0, 1000.0, 4000.0, 8000.0, 12_000.0, 18_000.0] {
        println!("  {:>7.0} Hz  {:>8.2} dB", f, engine.response_db(f));
    }
    println!(
        "  biggest boost in the chain: {:+.1} dB (the level stage starts folding above ~0 dBFS)",
        engine.peak_boost_db()
    );
}
