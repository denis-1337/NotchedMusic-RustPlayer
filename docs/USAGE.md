# Using Notched Music

[← back to the README](../README.md)

## The window

```
┌ File Playback Filters Presets Audio ? ─────────────────────────────────────┐
│ |< prev   > play   [] stop   next >|   ──────── 0:00 ────  +0.0 dB  mute   │
├ playlists ───────────┬──────────────────────────────────────────────────── ┤
│ Add… Remove Up Down  │   response curve (drag the coloured handles)       │
│  1  Track title      │                              ┆ probe tone         │
│  2  …                ├──────────────────────────────────────────────────── ┤
│                      │ Filter 1  Filter 2  Filter 3  Filter 4  F5   F6    │
│                      ├──────────────────────────────────────────────────── ┤
│                      │ Probe tone …  − octave + octave       Copy to filter│
├──────────────────────┴──────────────────────────────────────────────────── ┤
│ stopped · 3/10 48000 Hz Built-in Audio buffer 1952 ms period 20 ms  ▁▂▃   │
└────────────────────────────────────────────────────────────────────────────┘
```

Everything fits in one window; the filter area scrolls if the window is short (six panels need more
room than three did), and the playlist panel can be widened by dragging its border.

The `View` menu offers `Playlist` (`Ctrl+P`) and `Sliders in the filters`.  The window is designed
down to **470 × 330** (that is also the smallest it will accept): under 720 px the transport becomes
two rows and the volume a number you can type, under 760 px the status line does the same, and when a
filter panel would get narrower than about 185 px the filters lose their sliders and the unit and
second decimal of the frequency field.  How the six panels are arranged follows the window height:
below 780 px they all share **one row**, because two rows of panels plus a readable curve is more
height than a small screen has; above that they use three columns and two rows unless the window is
wide enough (1230 px) for one row of six.  The curve then takes exactly the height the panels do not
need, so resizing the window does not leave a dead strip under the filters.  The built-in file dialog
and the device list size themselves to the screen as well, which is what keeps them off the taskbar on
a 1366 × 768 laptop.  `--size 800x600` starts the program at a chosen size, and the layout test
renders 470 × 330, 520 × 400, 700 × 500, 900 × 620 and 1400 × 900 and complains if anything is painted
past the window edge.

## Playing

* **Add files**: `File ▸ Add files…` (`Ctrl+O`) opens a small built-in browser.  Type a path, press
  `go`, pick files with a click (or double-click to open a folder), then `Add selection`.  The button
  `Add all audio in this folder` takes the whole folder in one go — that is also what `Ctrl+Shift+O`
  does for the folder you were last in.
* **Drag and drop** files or folders straight onto the window.
* **Double-click** a row to play it.  `Up`/`Down` in the playlist panel (or `Ctrl+←`/`Ctrl+Right`)
  reorder/skip, `Remove` (`Delete`) drops a row, `File ▸ Clear playlist` empties it.
* Playlists can be stored and reloaded (`File ▸ Save playlist…` / `Load playlist…`).  They are plain
  text: a `# notchedmusic playlist v1` line and one path per line, so you can edit them by hand.
  Relative paths are resolved against the playlist file.
* Supported formats are whatever the built-in decoder reads: MP3, AAC/M4A, Ogg Vorbis/Opus, FLAC,
  WAV, AIFF and a few more.  Sample rates do not matter — anything is resampled to the rate your
  sound device runs at.
* Track titles, artists and lengths come from the file tags as soon as the file has been looked at,
  which happens in the background right after you add it.

## The six filters

Filters are wired in series: filter 1 feeds filter 2, that feeds filter 3, and so on to filter 6.
Each has its own panel and its own colour in the curve (blue, green, orange, red, violet, cyan).
Everything you do is audible immediately, in all six at once.

| Kind | What it does |
|---|---|
| **Notch** | removes one narrow band, leaves everything else alone |
| **Band stop (TMNMT)** | removes a whole band of stated width, always to silence; no Q, no gain |
| **Bell** | boosts or cuts a band centred on f0 |
| **Low shelf** | turns the bass up or down below f0, flat above |
| **High shelf** | turns the treble up or down above f0, flat below |
| **Low cut** | rolls off everything *under* f0 (rumble, the fundamental of a hum) |
| **High cut** | rolls off everything *over* f0 (hiss, harsh top end) |

The last two are named after what you hear, not after the circuit: a "low cut" is electrically a
high-pass.  A shelf really is a shelf — the half-way point of the boost/cut sits exactly on f0, at
every sample rate, which is checked for rates from 8 kHz to 192 kHz.

| Control | What it does |
|---|---|
| **Kind** | the seven shapes above; the panel below the controls says what the current one is for |
| **freq** | Drag the number for 1 Hz steps, hold **Alt** for 0.01 Hz steps, or click and type it exactly.  The slider under it is the logarithmic overview.  **÷2** and **×2** move it one octave at a time, always relative to the value the filter has now.  On a narrow panel the unit and the second decimal disappear, and the octave buttons share their row with Q. |
| **Q** | Width.  High Q = narrow.  Measured for a notch at 4 kHz: `Q 1` → 2505…6256 Hz, `Q 2.8` → 3370…4734 Hz (about half an octave), `Q 8` → 3767…4246 Hz.  The panel prints the width under the value.  For the four other shapes Q is the *slope*: `0.707` is the smooth textbook curve, higher Q makes the transition steeper and adds a little ringing. |
| **order** | 1…4: the same filter several times in a row.  A notch gets much deeper and a little wider (at 2 kHz/Q 1: 1239…3210 Hz for order 1, 751…5177 Hz for order 4); a shelf or cut twice as many times rolls off twice as hard.  A band stop is fixed at two stages and shows no order choice. |
| **band** | Only for a band stop: the width in octaves between the two −3 dB points, 0.25…1.5 in the panel (a preset file may carry 0.05…6).  The panel prints the two frequencies under it. |
| **gain** | Bell and the two shelves, −48…+48 dB.  Not offered for a notch, a band stop or the cuts, which always cut. |

Changes take effect while the music plays — no restarting, no re-encoding, no click.  Use the checkbox
in a panel's header (or `Filters` in the menu bar) to switch a single filter off temporarily, and `B`
to bypass all six at once (the settings stay as they are).

**Which one for what?**  Tonally matched notching wants a **notch**: it removes a narrow slice and
leaves everything else alone.  A **bell** softens a harsh resonance by a few dB without punching a hole,
or brings back brightness after several notches made the music dull (+2 dB wide around 8 kHz).  If the
music sounds dull *and* boomy, that is a job for the shelves rather than more notches: a high shelf at
8 kHz with +3 dB and a low shelf at 150 Hz with −2 dB costs almost nothing in the middle.  Rumble from
a vinyl rip or a live recording goes away with a **low cut** at 40 Hz, hiss with a **high cut** at
16 kHz — both are gentler than a bell because nothing in the range you care about is touched.

**Band stop for TMNMT.**  For tinnitus retraining the shape you want is usually not a narrow notch but a
band that is really gone: a **band stop**.  It is a minimal-phase Butterworth band stop of the fourth
order, built as two biquad stages in 64-bit float, and it is always fully damped — there is no depth to
set.  You give it two numbers: the centre frequency and the bandwidth in octaves.  The bandwidth is the
distance between the two −3 dB points, `flow = fc · 2^(−bw/2)` and `fhigh = fc · 2^(+bw/2)`, so a stop
at 1000 Hz with 0.5 octaves removes 841…1189 Hz completely and is back at 0 dB a fraction of an octave
outside that (measured: −0.05 dB half an octave past the edge).  Half an octave is the sensible default;
0.25 leaves more music standing, 1.0 or 1.5 covers several harmonics of one tone at once.  Compare with
the panel's own checkbox (or `B`) rather than with a second preset — the coefficients are recomputed the
moment you move a control, so switching is instant.  The built-in preset **TMNMT band stop** starts you
off with 1000 Hz / 0.5 octaves and all other bands off.

One limit is physical: the upper edge has to stay below Nyquist, so a wide stop cannot sit high.  The
frequency field of a band stop simply stops at `fc = limit / 2^(bw/2)` — with a 48 kHz output and 1.5
octaves that is about 13.1 kHz, with an 8 kHz output and 0.5 octaves about 3.3 kHz.  Presets that ask
for the impossible (written on a machine with a higher rate) are pulled down to the highest buildable
centre instead of failing.

**Watch the total.**  Six bands can ask for far more level than the signal has.  When the chain wants
more than about +6 dB the filter area prints a warning, because that is the point where the output
stage starts folding peaks — and folded peaks are the crackling you can hear without knowing where it
comes from.  Take a shelf back or use the cuts instead of stacking boost.

## The curve

The plot on the right is the summed response of all six filters, 20 Hz to 20 kHz, −96…+24 dB.

* Drag a **handle** left/right to move that filter.  Hold **Alt** while dragging to change its gain
  instead (bell and shelf filters).
* Click a handle or a panel to select a filter; the selected panel is highlighted.
* A thin red line marks the probe frequency, so you see exactly where the tone sits relative to your
  notches.
* Every enabled filter's own centre frequency is one of the drawn samples (for a band stop, both of its
  −3 dB points as well, which are printed under the bandwidth field).  Without that, a deep narrow hole
  can fall between two of the ~1230 log steps and be drawn far too shallow: a −286 dB notch at 4 kHz once
  looked like a −30 dB dip because the nearest sample sat 8 Hz away.  The filter was always that deep; the
  curve just missed the bottom.
* The curve is drawn from the same maths the audio engine uses, so what you see is what you hear.

## Finding the frequency that bothers you

The probe tone is a separate signal path: it works while nothing is playing, while paused and while
playing, and it is mixed in *after* all six filters, so a notch can never eat the tone you are
measuring with.  You can therefore find your frequency before you open a single file.

1. Play something you like, ideally with content around the region of your tinnitus.
2. In the **Probe tone** row under the filters, press the on/off box.  You hear a pure tone.
3. Set the level to something you can hear clearly but that is not unpleasant — −25 dBFS is a good
   starting point.  The level is ramped, so turning it up will not slap you.
4. Move the frequency slowly, using the arrow keys in the frequency box (1 Hz steps, **Alt** for
   0.01 Hz), the **− octave** / **+ octave** buttons (`[` and `]`) for whole steps, or the slider for a
   sweep.  The line under the buttons shows where the three octaves below and above would be.
   Somewhere you will notice the probe getting louder, or "sharper", or your tinnitus appearing to
   double.  That is your frequency; write it down or just leave the probe there.
5. Press **Copy to filter** — the selected filter is set to that frequency and switched on.  Now
   switch the probe off (box again) and listen: that's your music without that slice.
6. Narrow or widen with `Q`, deepen with `order`.  If the ringing still sneaks through, try order 2,
   or notch a second nearby frequency with filter 2.

The highest frequency the probe can reach depends on the output rate, because a tone has to stay below
Nyquist: 3.8 kHz at 8 kHz output, 10.5 kHz at 22.05 kHz, 22.8 kHz at 48 kHz, 24 kHz at 96 kHz and
above.  The frequency box simply refuses anything higher — an aliased probe tone would send you
notching the wrong frequency.

Tips: match the probe level down (towards −40 dBFS) while you search — the frequency where a very
quiet tone is still audible is usually the one worth notching.  Notch on both ears if the tinnitus is
in both; the player has no per-ear filters, so notch the average of the two if they differ.
If you already know your frequency from an audiogram or an app, skip straight to typing it in.

## Presets

* `Presets` in the menu bar lists the built-in presets and everything you saved yourself; `*` marks
  what is currently active.  Built-in: **Notched Music** (notch 4000 Hz, Q 2.8, order 1),
  **TMNMT band stop** (band stop 1000 Hz, 0.5 octaves, everything else off) and
  **Flat (all filters off)**.
* `Save current as…` (`Ctrl+Shift+S`) stores filters, volume and probe into
  `~/.config/notchedmusic/presets/<name>.json`.  A preset with the same name as a built-in one
  replaces it in the menu.
* `Reset filters to factory preset` (`Ctrl+R`) throws your current settings away and starts from
  the built-in notch.
* Whatever you had when you closed the program is restored on the next start (it is also written to
  `~/.config/notchedmusic/last-settings.json`, and that file is what `--preset` falls back to).

## Audio

`Audio` in the menu bar holds everything about the output: the device list (current one marked `*`;
pick another and playback continues through it immediately), `Sample rate` with 44100/48000/88200/
96000 Hz, `Audio buffer`, and the backend in use (ALSA, PulseAudio or PipeWire through the ALSA
plugin).  `refresh devices` re-reads the list after you plugged something in.  The device list has its
own scroll area, so the settings below it stay reachable even on a machine that names ten devices —
earlier versions pushed them off the bottom of the menu, where no menu can scroll.

### Audio buffer

`Audio ▸ Audio buffer` sets how much audio the sound card asks for in one callback (the hardware
period): *automatic* (20 ms), 5, 10, 20, 40, 80 or 160 ms, also as `--buffer-ms 40` on the command
line.  The menu shows what the card then actually asks for, in frames, and it tells you in orange when
callbacks have already had to wait.
Bigger means a busy machine, a file browser full of folders or another program stealing the CPU
usually goes unnoticed; smaller means the knobs react a few milliseconds sooner.  The program used to
ask the driver for its smallest period — often 2 ms, which means 750 callbacks a second and a good
chance that one of them is served late.  20 ms is the default now.

On top of that the player keeps its own reservoir: about **2 s** of decoded audio in the buffer, of
which at least 0.5 s is held ready, and the *next* track is decoded in the background while the current
one plays.  Those are the two reasons a track change and a click in the playlist normally cost nothing.

The status line tells you what is happening there: `buffer` is how much decoded audio is waiting,
`period` the size you chose, `N dropouts` how often the reservoir ran dry during playback, and
`N late` how often a callback arrived while the interface was holding the filters and had to wait for
it.  A few are normal.  If `dropouts` grows while you listen, pick a bigger period; if `late` grows
together with audible stutters, the machine is too busy for that period — 40 or 80 ms usually settles
it, and the menu says so when it happens.

`--no-sound` (or `NM_NO_SOUND=1`) runs the whole program without touching a sound device — handy over
SSH or for testing filters visually.

## Keyboard

`Space` play/pause · `Esc` stop · `←`/`→` ±5 s · `Ctrl+←`/`Ctrl+→` previous/next · `Home` to the
start · `1`…`6` select filter · `[` / `]` probe one octave down/up · `Up`/`Down` volume ±5 dB
(`Alt` ±1 dB) · `M` mute · `B` bypass ·
`R` repeat off/all/one · `S` shuffle · `Ctrl+O` add files · `Ctrl+Shift+O` add last folder ·
`Ctrl+R` factory filters · `Ctrl+Shift+S` save preset · `Ctrl+P` playlist on/off · `Ctrl+Q` quit ·
`F1` this list in the program.

## Troubleshooting

| Symptom | What to do |
|---|---|
| No sound, status bar shows an error | The chosen device disappeared or is busy.  Pick another one in `Audio`, then `refresh devices`. |
| Sound stutters | Something else owns the device at a high priority, or the machine is loaded.  Pick a bigger **Audio buffer** (40, 80 or 160 ms) and try 48000 Hz in the `Audio` menu.  The status line separates the two failure modes: `dropouts` means the decoded reservoir ran dry (bigger buffer, fewer folders in one go), `late` means a callback could not get its turn (bigger period). |
| It crackles or pops now and then | Usually too much total boost: the filter area warns above +6 dB, and the soft clipper folds everything above 0 dBFS.  Take a shelf back, or press `B` and compare.  If it is not the level, look at `late` in the status line and raise the period. |
| A track change sounds like a short gap | The next track is prefetched, so this should not happen with local files.  It can on a slow network share; the prefetch simply does not finish in time. |
| A track will not play | `--list-presets`/the error message in the status bar tells you what the decoder said.  Unusual containers (some `.m4a` with DRMs) cannot be read; everything you bought as plain MP3/AAC/FLAC works. |
| Playlist shows file names instead of titles | The background tag reader has not got there yet, or the file has no tags. |
| The curve shows a notch that is much shallower than the numbers | It is the curve, not the filter: the exact centre frequency is drawn as its own sample now, so the hole reaches its real depth.  Check with `notched-music --report`, which prints the measured depth. |
| Window looks cramped | `Ctrl+P` hides the playlist, `View → Sliders in the filters` removes the sliders, and the filter area scrolls.  The layout is checked down to 470 × 330; the window size is remembered. |
| Everything sounds muffled | You probably have a wide bell with negative gain or several notches stacked.  Press `B` to compare with and without filters. |

## What this player deliberately does not do

It does not transcode or write to your music files, does not phone home, has no streaming services, no
library database and no visualisations.  It plays files and filters them.
