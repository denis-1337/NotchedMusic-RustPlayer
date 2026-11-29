// SPDX-License-Identifier: Apache-2.0
//! Decoding: header peeking, full decode, resampling, playlist expansion.
//!
//! These tests need real music.  Point `NM_TEST_MUSIK` at a folder with a few
//! audio files (or `NM_TEST_FILE` at a single one); without them the tests
//! skip themselves.

use std::path::{Path, PathBuf};

use notchedmusic::decode::{self, Decoder, peek};

fn music_dir() -> Option<PathBuf> {
    if let Ok(one) = std::env::var("NM_TEST_FILE") {
        let p = PathBuf::from(one);
        if p.is_file() {
            return Some(p);
        }
    }
    let dir = match std::env::var("NM_TEST_MUSIK") {
        Ok(d) => PathBuf::from(d),
        Err(_) => {
            let home = std::env::var("HOME").ok()?;
            PathBuf::from(home).join("Musik")
        }
    };
    if dir.is_dir() { Some(dir) } else { None }
}

/// The largest audio file below `dir`, so that a skip is unlikely to be about
/// a broken little sample.
fn biggest_file() -> Option<PathBuf> {
    let root = music_dir()?;
    if root.is_file() {
        return Some(root);
    }
    let mut best: Option<(u64, PathBuf)> = None;
    for path in decode::expand_paths(&[root]) {
        let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        if size > 500_000 && best.as_ref().map(|(b, _)| size > *b).unwrap_or(true) {
            best = Some((size, path));
        }
    }
    best.map(|(_, p)| p)
}

/// Most tests below are meaningless without music; skip quietly instead of
/// failing, so the suite also passes on a machine without audio files.
macro_rules! file_or_skip {
    () => {
        match biggest_file() {
            Some(p) => p,
            None => {
                eprintln!("skipping: set NM_TEST_MUSIK or NM_TEST_FILE to a real audio file");
                return;
            }
        }
    };
}

#[test]
fn header_peek_reports_a_plausible_length() {
    let path = file_or_skip!();
    let (tags, duration) = peek(&path);
    println!(
        "{} -> {duration:.1} s, title {:?}",
        path.display(),
        tags.title
    );
    assert!(duration > 5.0, "{path:?}: header claimed {duration:.1} s");
    assert!(duration < 3600.0, "{path:?}: {duration:.1} s is not a song");
}

#[test]
fn full_decode_is_as_long_as_the_header_said() {
    let path = file_or_skip!();
    let (_, claimed) = peek(&path);
    let decoded = decode::decode(&path, 48_000).expect("decode");
    let seconds = decoded.samples.len() / 2 / 48_000;
    println!(
        "{}: {} s decoded, header said {claimed:.1} s",
        path.display(),
        seconds
    );
    assert!(seconds > 5, "only {seconds} s decoded");
    assert!(
        (seconds as f64 - claimed).abs() < 2.0,
        "{path:?}: decoded {seconds} s but the header said {claimed:.1} s"
    );
    assert_eq!(decoded.rate, 48_000);
}

#[test]
fn decoded_audio_actually_moves() {
    let path = file_or_skip!();
    let decoded = decode::decode(&path, 44_100).expect("decode");
    let mut peak = 0f32;
    let mut sum = 0f64;
    for &s in &decoded.samples {
        peak = peak.max(s.abs());
        sum += (s as f64) * (s as f64);
    }
    let rms = (sum / decoded.samples.len() as f64).sqrt();
    println!("peak {peak:.3}, rms {rms:.4}");
    assert!(peak > 0.05, "the file decoded to silence (peak {peak})");
    assert!(peak <= 1.0 + 1e-3, "samples above full scale: {peak}");
    assert!(rms > 1e-4, "rms {rms} — nothing but noise");
}

#[test]
fn chunk_by_chunk_reading_reaches_the_end() {
    let path = file_or_skip!();
    let mut dec = Decoder::open(&path, 48_000).expect("open");
    let mut out: Vec<f32> = Vec::new();
    while !dec.finished {
        dec.next_chunk(&mut out, 8192);
    }
    let seconds = out.len() as f64 / 2.0 / dec.rate as f64;
    println!("{}: {seconds:.2} s at {}", path.display(), dec.rate);
    assert!(seconds > 5.0);
    assert!(
        out.iter().all(|s| s.is_finite()),
        "NaN or inf in the output"
    );
}

#[test]
fn seeking_lands_near_the_requested_place() {
    let path = file_or_skip!();
    let mut dec = Decoder::open(&path, 44_100).expect("open");
    let mut chunk: Vec<f32> = Vec::new();
    let got = dec.next_chunk(&mut chunk, 4096);
    assert!(got > 0, "nothing decoded from {:?}", path);
    let at = dec.seek(30.0).expect("seek");
    println!("seek to 30 s landed at {at:.2} s");
    assert!((at - 30.0).abs() < 2.0, "seek landed at {at:.2} s");
    chunk.clear();
    let got = dec.next_chunk(&mut chunk, 4096);
    assert!(got > 0, "no audio after seeking");
}

#[test]
fn expansion_drops_unsupported_and_keeps_audio() {
    let dir = std::env::temp_dir().join(format!("nm-decode-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("album")).unwrap();
    std::fs::write(dir.join("notes.txt"), b"not music").unwrap();
    let fake = dir.join("album").join("song.mp3");
    std::fs::write(&fake, b"not really an mp3 either").unwrap();
    let files = decode::expand_paths(std::slice::from_ref(&dir));
    // The listing is by extension, the decoder is the one that complains.
    assert!(
        files.iter().any(|p| p == &fake),
        "expansion lost {:?}",
        fake
    );
    assert!(decode::is_supported(Path::new("a/b.FLAC")));
    assert!(!decode::is_supported(Path::new("a/b.txt")));
    assert!(
        decode::decode(&fake, 44_100).is_err(),
        "junk decoded as audio"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn missing_files_give_a_readable_error() {
    let path = Path::new("/definitely/not/here.mp3");
    let err = decode::decode(path, 44_100).unwrap_err().to_string();
    println!("{err}");
    assert!(
        err.contains("here.mp3") && err.to_lowercase().contains("read"),
        "unhelpful message: {err}"
    );
}
