# Notched Music (Rust)

**NotchedMusic-RustPlayer** — a Linux music player with three live band-stop/band-pass filters.

A small, self-contained music player for Linux that cuts narrow notches into music while it plays.
It is made for **tinnitus retraining / notched audio**: you find the frequency that bothers your ears,
tell the player once, and every song from then on plays without that sliver of sound — live, in real
time, without re-encoding your files.

[![CI](https://github.com/denis-1337/NotchedMusic-RustPlayer/actions/workflows/ci.yml/badge.svg)](https://github.com/denis-1337/NotchedMusic-RustPlayer/actions/workflows/ci.yml)

![The window: playlist, response curve with a deep notch at 4 kHz, three filter panels](docs/oberflaeche.png)

Written in Rust. One binary, no Python, no ffmpeg, no Qt, no web runtime.

---

## What it does

* **Three filters in series**, each of them either
  * a **notch** (band-stop) that removes a tone, or
  * a **bell** (peaking) that softens or lifts a band.
* **Precise controls**: frequency in 0.01 Hz steps, Q from 0.05 to 200, gain ±48 dB, order 1…4
  (a filter can be stacked up to four times for depth).
* Everything is applied **while the music plays** — a change is audible in about a third of a second
  and never clicks, because filter coefficients are cross-faded, not swapped.
* **Live response curve** you can drag: grab a handle and pull the notch across the spectrum.
* **Tone probe**: play a quiet sine (20 Hz…20 kHz, level adjustable) to find your frequency, then copy
  it straight into a filter.
* **Playlists**: drop files or whole folders, queue up an album, shuffle, repeat, seek.
  Decodes MP3, AAC/M4A, Ogg, FLAC, WAV and more — no external program needed.
* Goes down to 520 × 400: the filter row gives up its sliders, transport and status line split into
  two rows, and `Ctrl+P` hides the playlist altogether
* Remembers everything: the last filters, volume, window size and the chosen output device come back
  on the next start.
* **Portable**: one 9 MB binary that only needs the system ALSA library.

## Installation

### 1) Ready to run

Grab the newest [release](../../releases) and unpack it:

```bash
tar xf notched-music-1.0.0-linux-x86_64.tar.gz
cd notched-music-1.0.0-linux-x86_64
./notched-music
```

That is all. Nothing is installed, nothing is written outside your own configuration folder.
The same archive works on any x86-64 Linux with glibc ≥ 2.31 (Ubuntu 20.04+, Debian 11+, Fedora 34+, Arch).

Two more shapes of the same build:

```bash
./notched-music-1.0.0-linux-x86_64.run   # self-extracting, installs to ~/.local/share/notchedmusic
notched-music-1.0.0-x86_64.AppImage       # one single file, run it anywhere (FUSE or --appimage-extract)
```

If you like an application-menu entry:

```bash
./install.sh          # links the binary into ~/.local/bin and installs a .desktop file
```

`./install.sh --uninstall` removes both again.

### 2) Build it yourself

```bash
git clone https://github.com/denis-1337/NotchedMusic-RustPlayer.git
cd NotchedMusic-RustPlayer
./build.sh            # release binary in ./dist , prints the path
```

You need a Rust toolchain (1.85 or newer, <https://rustup.rs>), a C compiler, and the ALSA development
headers — on Debian/Ubuntu: `sudo apt install build-essential pkg-config libasound2-dev`.
On a machine without network access, add `--offline` (the vendored crate cache is not shipped, so do
one online build first).

## Finding your frequency

This is the whole idea behind the program, so here is the shortest way:

1. Open the file menu and add a song or a folder, then press **Space**.
2. Open the **Probe** row under the filters and switch it on. Start somewhere in the range where your
   tinnitus lives — 4 kHz is a good beginning — and turn the level up until you hear the tone clearly
   but not uncomfortably (−25 dBFS is a sane start).
3. Move the probe frequency slowly with the arrow keys or by typing. The spot where the tone sounds
   loudest, harsher, or "like your own tinnitus doubled" is your frequency.
4. Press **Copy to filter 1**. Filter 1 becomes a notch at exactly that frequency.
5. Press **1** to select the filter, set the width: `Q 2.8` (the factory default) takes out roughly
   half an octave around it; `Q 8` is a narrow slot. Use **order 2** if the ringing still slips through.
6. Play on. The notch stays for every song and every start of the program — it is saved automatically.

The default preset ("Notched Music") is a single notch at 4000 Hz with Q 2.8, because that is where
most tonally matched notches end up. If you already know your frequency, just type it in and hit Enter.

## Filters

| | Notch | Bell |
|---|---|---|
| removes | one tone | — |
| adds | — | one band (up to +48 dB) or softens it (down to −48 dB) |
| width | `Q` (higher = narrower) | `Q` |
| depth | `order` 1…4 (each stage adds ~6 dB more at the centre) | gain |

Measured on this build (`notched-music --report`):

```
Notch at 2000 Hz, Q 1 — depth and width by order
 order       depth       width (-3 dB)
     1    < -300 dB      1239 … 3210 Hz
     2    < -300 dB       982 … 4020 Hz
     3    < -300 dB       843 … 4648 Hz
     4    < -300 dB       751 … 5177 Hz

Bell at 1000 Hz, Q 1 — does it reach the asked-for gain?
    asked    measured
  -24.0 dB    -24.00 dB
  -12.0 dB    -12.00 dB
   -6.0 dB     -6.00 dB
    3.0 dB      3.00 dB
   12.0 dB      12.00 dB
```

A notch at its own frequency is numerically a perfect zero (below −300 dB), a bell hits its gain to
0.01 dB. In a live recording through a PipeWire null sink, switching a 4 kHz/Q 2.8 notch on while a
1 kHz reference tone kept playing moved the 4 kHz tone from −14.0 dBFS to −123.6 dBFS while the
reference stayed at −14.0 dBFS — the filter does exactly what it is told and nothing else.

## Using the window

| Where | What |
|---|---|
| Playlist (left) | rows, double-click to play, `Add…`, `Remove`, `Up`, `Down`; files can be dropped into the window from any file manager |
| Curve (right) | frequency/dB plot; drag a handle sideways to move a filter, hold **Alt** while dragging to change its gain (bell filters) |
| Filter panels | kind, frequency, Q, order, gain; the panel border shows which filter is selected |
| Probe | test tone with its own frequency and level |
| Status bar | playback state, sample rate, output device, buffer fill, level meter |

Keyboard:

| Key | Action |
|---|---|
| `Space` | play / pause |
| `Esc` | stop |
| `←` / `→` | 5 seconds back / forward |
| `Ctrl+←` / `Ctrl+→` | previous / next track |
| `1` `2` `3` | select filter 1/2/3 |
| `Up` / `Down` | volume ±5 dB (**Alt** for ±1 dB) |
| `M` | mute |
| `B` | bypass all filters |
| `R` | repeat off / all / one |
| `S` | shuffle |
| `Home` | back to the beginning of the track |
| `Delete` | remove the selected playlist row |
| `Ctrl+O` | add files (the browser also has "add everything in this folder") |
| `Ctrl+Shift+O` | add every audio file in the last folder |
| `Ctrl+R` | filters back to the factory preset |
| `Ctrl+Shift+S` | save the current filters as a preset |
| `Ctrl+Q` | quit |
| `Ctrl+P` | show or hide the playlist |
| `F1` | this list |

## Command line

```
notched-music [options] [files or folders …]

  -p, --preset NAME      start with this preset
  -d, --device ID        output device, see --list-devices ("default" = system default)
  -r, --rate HZ          output sample rate (8000…192000, default 48000)
      --size WxH         window size to start with, e.g. 800x600 (smallest 520x400)
      --no-sound         decode and filter without opening a sound device
      --list-devices     print the output devices this machine offers
      --list-presets     print the available presets
      --selftest         check the DSP against analytic references and exit
      --report           print measured filter depths and widths, then exit
      --shot FILE        save one rendered frame as PNG and exit (for docs)
  -h, --help             usage
  -V, --version          version
```

Environment: `NM_NO_SOUND=1` forces silent mode, `NM_TEST_MUSIK=/pfad` tells the test suite where your
own music is, `XDG_CONFIG_HOME` moves the configuration folder.

## Files it touches

| File | Purpose |
|---|---|
| `~/.config/notchedmusic/last-settings.json` | filters, volume, knee, probe — written automatically |
| `~/.config/notchedmusic/settings.json` | output device and rate, window size, playlist and slider visibility, last folder, preset name |
| `~/.config/notchedmusic/presets/*.json` | your own presets |
| wherever you save them | playlist files: one path per line, starting with `# notchedmusic playlist v1` |

Nothing leaves your machine, no network access at runtime. Preset files are plain JSON and can be
shared; older presets from earlier versions are read as they are.

## Tests

```bash
NM_TEST_MUSIK="/path/to/your/music" cargo test --offline
```

23 tests cover the biquad maths (against analytic references), the filter chain against a direct
cascade, live filter switching (click-free), the resampler (length and aliasing), preset files,
decoding of real files (duration, seeking, chunk-wise reading, garbage files) and, if a sound device
exists, three seconds of real output without a single dropout. Without a sound device those tests step
aside instead of failing.

## License

Apache License 2.0 — see [LICENSE](LICENSE) and [NOTICE](NOTICE).
Documentation: [docs/USAGE.md](docs/USAGE.md) (operating detail) and
[docs/DEVELOPMENT.md](docs/DEVELOPMENT.md) (design, building, packaging).
