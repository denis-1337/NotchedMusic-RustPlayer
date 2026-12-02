# Notched Music (Rust)

**NotchedMusic-RustPlayer** — a Linux music player with six live filters: notch, bell, shelf and cut.

A small, self-contained music player for Linux that cuts narrow notches into music while it plays.
It is made for **tinnitus retraining / notched audio**: you find the frequency that bothers your ears,
tell the player once, and every song from then on plays without that sliver of sound — live, in real
time, without re-encoding your files.

[![CI](https://github.com/denis-1337/NotchedMusic-RustPlayer/actions/workflows/ci.yml/badge.svg)](https://github.com/denis-1337/NotchedMusic-RustPlayer/actions/workflows/ci.yml)

![The window: playlist, response curve, six filter panels with notch, bell, shelf and cut filters](docs/oberflaeche.png)


Written in Rust. One binary, no Python, no ffmpeg, no Qt, no web runtime.

---

## What it does

* **Six filters in series**, each of them one of seven shapes:
  * a **notch** (band-stop) that removes one tone,
  * a **band stop for TMNMT** — a fourth-order Butterworth band stop with full fixed depth, set by
    centre frequency and bandwidth in octaves, no Q to fiddle with,
  * a **bell** (peaking) that softens or lifts a band,
  * a **low shelf** / **high shelf** that turns bass or treble up or down without touching the middle,
  * a **low cut** / **high cut** that rolls off everything under / over the frequency (rumble, hiss).
* **Precise controls**: frequency in 0.01 Hz steps, Q from 0.05 to 200, gain ±48 dB, order 1…4
  (a filter can be stacked up to four times for depth).  A band stop is set by bandwidth instead:
  0.25…1.5 octaves in the panel, 0.5 by default.
* Everything is applied **while the music plays** — a change is audible in about a third of a second
  and never clicks, because filter coefficients are cross-faded, not swapped.
* **Live response curve** you can drag: grab a handle and pull the notch across the spectrum.
* **Tone probe**: a quiet sine (1 Hz up to just under Nyquist, level adjustable) to find your
  frequency, then copy it straight into a filter.  It runs on its own — while the music is stopped,
  paused or playing — and it is mixed in *after* the filters, so a notch can never swallow the tone you
  are measuring with.  `− octave` / `+ octave` buttons (and `[` / `]`) jump whole octaves.
* **Playlists**: drop files or whole folders, queue up an album, shuffle, repeat, seek.
  Decodes MP3, AAC/M4A, Ogg, FLAC, WAV and more — no external program needed.
* **Keeps its buffer out of the trouble**: about 2 s of decoded audio waiting, the next track decoded
  in the background, and a hardware period you can set to 5…160 ms (`Audio ▸ Audio buffer`,
  `--buffer-ms`).  The status line distinguishes the two ways audio can go wrong: *dropouts* (the
  reservoir ran dry) and *late* callbacks (the callback had to wait for the interface).  Neither the
  status line nor the plot ever takes the audio lock, and the decoder threads run below the audio
  thread's priority.
* Goes down to 470 × 330: on a short screen all six filters share one row and give up their sliders,
  transport and status line split into two rows, the curve takes exactly the height the panels do not
  need, and `Ctrl+P` hides the playlist altogether
* Remembers everything: the last filters, volume, window size and the chosen output device come back
  on the next start.
* **Portable**: one 9 MB binary that only needs the system ALSA library.

## Installation

### 1) Ready to run

Grab the newest [release](../../releases) and unpack it:

```bash
tar xf notched-music-1.2.0-linux-x86_64.tar.gz
cd notched-music-1.2.0-linux-x86_64
./notched-music
```

That is all. Nothing is installed, nothing is written outside your own configuration folder.
The same archive works on any x86-64 Linux with glibc ≥ 2.31 (Ubuntu 20.04+, Debian 11+, Fedora 34+, Arch).

Two more shapes of the same build:

```bash
sh notched-music-1.2.0-linux-x86_64.run   # self-extracting, installs to ~/.local/share/notchedmusic
./notched-music-1.2.0-x86_64.AppImage     # one single file, run it anywhere
```

`sh …run` rather than `./…run`: a file downloaded from the release page arrives without an executable
bit, and `chmod +x` is an extra step nobody remembers.  The AppImage starts on Arch and CachyOS, which
ship no `libfuse2` any more; on a machine that still refuses to mount it, unpack it and run the
program from there:

```bash
./notched-music-1.2.0-x86_64.AppImage --appimage-extract
./squashfs-root/AppRun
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

| | Notch | Band stop (TMNMT) | Bell | Low / high shelf | Low / high cut |
|---|---|---|---|---|---|
| removes | one tone | a band, to silence | — | — | everything under / over f0 |
| adds | — | — | one band, ±48 dB | one side of f0, ±48 dB | — |
| `Q` | width (higher = narrower) | —, bandwidth instead | width | slope of the transition | width of the corner |
| `order` | 1…4, each stage deepens the hole | fixed: two biquads | multiplies the gain | steepens the roll-off | steepens the roll-off |

Six panels, six colours, all of them live while the music plays.  `B` bypasses the whole chain.

The **band stop** is the one built for TMNMT (tinnitus retraining): a minimal-phase Butterworth band
stop of the fourth order, two biquad stages in 64-bit float.  Its −3 dB points follow from the
bandwidth in octaves, `flow = fc · 2^(−bw/2)` and `fhigh = fc · 2^(+bw/2)`, so "1000 Hz, 0.5 octaves"
means 841…1189 Hz; the band inside those points is damped to silence (−132 dB measured), and outside
them the response is back to 0 dB within a fraction of an octave.  There is no Q and no gain: two
numbers and the bypass for a direct comparison.  The built-in preset `TMNMT band stop` starts with
1000 Hz / 0.5 octaves.  Since the upper edge has to stay under Nyquist, the frequency field of such a
band stops at `fc = limit / 2^(bw/2)` — an 8 kHz output cannot host a half-octave stop centred above
about 3.3 kHz, and the panel will not let you ask for the impossible.

![Six filter panels — low cut, low shelf, bell, notch, high shelf, high cut — with the response curve and the probe tone row below them](docs/filter_und_probenton.png)

![A band stop centred on 1 kHz, half an octave wide: silence between the two green −3 dB marks](docs/tmnmt_band_stop.png)

The curve samples the exact centre frequency of every enabled filter (and both −3 dB points of a band
stop), so what you see is the real depth of the hole and not the value at the nearest grid point: a
−286 dB notch used to be drawn as a −30 dB dip because 1230 logarithmic steps happened to miss it.

Measured on this build (`notched-music --report`):

```
Notch at 2000 Hz, Q 1 — depth and width by order
 order       depth       width (-3 dB)
     1    < -300 dB      1239 … 3210 Hz
     2    < -300 dB       982 … 4020 Hz
     3    < -300 dB       843 … 4648 Hz
     4    < -300 dB       751 … 5177 Hz

Six shapes at the rates a card can be set to — each at its own frequency
    rate       f0      notch   cut at f0  shelf at f0  stop at fc   probe max
    8000     1600     -299.7       -3.01         4.50       -51.5        3800
   16000     3200     -299.7       -3.01         4.50       -51.5        7600
   22050     4410     -299.7       -3.01         4.50       -51.5       10474
   44100     8000     -298.9       -3.01         4.50       -55.3       20948
   48000     8000     < -300       -3.01         4.50       -58.5       22800
   96000     8000     -285.7       -3.01         4.50       -83.6       24000
  192000     8000     -277.4       -3.01         4.50      -108.0       24000

Band stop for TMNMT — centre 1000 Hz, bandwidth given in octaves
 bw (oct)   −3 dB lo   −3 dB hi   at centre  ½ oct outside
     0.25      917.0     1090.5      -144.2         -0.01
     0.50      840.9     1189.2      -132.1         -0.05
     1.00      707.1     1414.2      -119.8         -0.21
     1.50      594.6     1681.8      -112.3         -0.39
```

A notch at its own frequency is numerically a perfect zero (below −300 dB), a bell hits its gain to
0.01 dB, a cut sits at exactly −3.01 dB on its own frequency and a shelf at exactly half of its gain —
on an 8 kHz output as much as on 192 kHz.  A band stop is −3.01 dB on both of its −3 dB points and
silent between them; its "stop at fc" number shrinks with the sample rate because the bilinear
transform squeezes everything above the centre together near Nyquist — at 48 kHz a stop centred on
15 kHz is −31.9 dB deep, which is still inaudible, and the panel will not let you get that close.
The probe column is the highest test tone that rate allows
(95 % of Nyquist, capped at 24 kHz): a probe that aliased would send you notching the wrong frequency,
which is exactly what an earlier version of this program did (its oscillator was 2π times too high). In a live recording through a PipeWire null sink, switching a 4 kHz/Q 2.8 notch on while a
1 kHz reference tone kept playing moved the 4 kHz tone from −14.0 dBFS to −123.6 dBFS while the
reference stayed at −14.0 dBFS — the filter does exactly what it is told and nothing else.

## Using the window

| Where | What |
|---|---|
| Playlist (left) | rows, double-click to play, `Add…`, `Remove`, `Up`, `Down`; files can be dropped into the window from any file manager |
| Curve (right) | frequency/dB plot; drag a handle sideways to move a filter, hold **Alt** while dragging to change its gain (bell filters) |
| Filter panels | six of them: kind, frequency (with ÷2/×2 for whole octaves), Q or — for a band stop — bandwidth in octaves, order, gain; the panel border shows which filter is selected; a warning appears when the chain asks for more boost than the output can carry |
| Probe | test tone: frequency, level, − octave / + octave, "Copy to filter" |
| Status bar | playback state, sample rate, output device, buffer fill, period size, dropouts, late callbacks, level meter |

Keyboard:

| Key | Action |
|---|---|
| `Space` | play / pause |
| `Esc` | stop |
| `←` / `→` | 5 seconds back / forward |
| `Ctrl+←` / `Ctrl+→` | previous / next track |
| `1` … `6` | select filter 1…6 |
| `[` / `]` | probe tone one octave down / up |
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
      --buffer-ms MS     hardware audio period: 0 (automatic, 20 ms), 2…200 ms
      --size WxH         window size to start with, e.g. 800x600 (smallest 470x330)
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
| `~/.config/notchedmusic/settings.json` | output device and rate, audio period, window size, playlist and slider visibility, last folder, preset name |
| `~/.config/notchedmusic/presets/*.json` | your own presets |
| wherever you save them | playlist files: one path per line, starting with `# notchedmusic playlist v1` |

Nothing leaves your machine, no network access at runtime. Preset files are plain JSON and can be
shared; older presets from earlier versions are read as they are — a file with three bands simply gets
three disabled bands on top, and the seven kind names are `notch`, `bandstop`, `bell`, `lowshelf`,
`highshelf`, `lowcut`, `highcut` (a band stop also carries `bw_oct`, older files default it to 0.5).

## Tests

```bash
NM_TEST_MUSIK="/path/to/your/music" cargo test --offline
```

49 tests cover the biquad maths for all seven shapes at ten sample rates (8 kHz … 192 kHz), the filter
chain against a direct cascade, live filter switching (click-free, including a +12 dB shelf switched in
while a tone plays), the six-band chain at maximum boost (finite, and never past the soft clipper), the
band stop's −3 dB edges against the octave formula, its depth, its zero pair (`b0 == b2`, which is what
makes it minimal phase) and the fact that its two stages are exactly two, the frequency ceiling that
keeps a band stop buildable on any rate, a band stop preset written by a faster machine loading on a
slower one, the probe tone's frequency and level at every rate, octave buttons and their Nyquist clamp,
the ring buffer (a track change really throws away what was still buffered), the resampler (length and
aliasing), preset files, decoding of real files (duration, seeking, chunk-wise reading, garbage files)
and, if a sound device exists, three seconds of real output plus a deliberately busy 1.6 s window — UI
work, filter changes and a lock held on purpose — with zero dropouts. `tests/test_contention.rs` is the
part that keeps the dropout from coming back: it proves the status line reads its numbers from atomics
instead of the audio mutex, that the boost warning is computed from the interface's own copy of the
bands, and it drives a six-second window of exactly the work the interface does every frame while real
music plays through the real device — asserting zero dropouts and zero waiting callbacks. Without a
sound device or music files those tests step aside instead of failing.

`notched-music --selftest` runs the same analytic checks without a test harness; `--report` prints the
measured tables quoted above.

## License

Apache License 2.0 — see [LICENSE](LICENSE) and [NOTICE](NOTICE).
Documentation: [docs/USAGE.md](docs/USAGE.md) (operating detail) and
[docs/DEVELOPMENT.md](docs/DEVELOPMENT.md) (design, building, packaging).
