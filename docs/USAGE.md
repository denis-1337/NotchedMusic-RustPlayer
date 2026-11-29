# Using Notched Music

[← back to the README](../README.md)

## The window

```
┌ File Playback Filters Presets Audio ? ─────────────────────────────────────┐
│ |< prev   > play   [] stop   next >|   ──────── 0:00 ────  +0.0 dB  mute   │
├ playlists ───────────┬──────────────────────────────────────────────────── ┤
│ Add… Remove Up Down  │   response curve (drag the coloured handle)        │
│  1  Track title      │                                                    │
│  2  …                ├──────────────────────────────────────────────────── ┤
│                      │  Filter 1      Filter 2      Filter 3              │
│                      ├──────────────────────────────────────────────────── ┤
│                      │  Probe tone …                       Copy to filter  │
├──────────────────────┴──────────────────────────────────────────────────── ┤
│ stopped · 3/10  48000 Hz  Built-in Audio  buffer 230 ms   ▁▂▃  level       │
└────────────────────────────────────────────────────────────────────────────┘
```

Everything fits in one window; the filter row scrolls if the window is short, and the playlist panel
can be widened by dragging its border.

The `View` menu offers `Playlist` (`Ctrl+P`) and `Sliders in the filters`.  The window is designed
down to **520 × 400**: under 720 px the transport becomes two rows and the volume a number you can
type, under 760 px the status line does the same, and when a filter panel gets narrower than about
185 px its sliders turn into drag values.  `--size 800x600` starts the program at a chosen size, and
CI renders 900 × 620 and 520 × 400 so the small layout stays checked.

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

## The three filters

Filters are wired in series: the output of filter 1 feeds filter 2, that feeds filter 3.  Each filter
has its own panel and its own colour in the curve (blue, green, orange).

| Control | What it does |
|---|---|
| **Kind** | `Notch (cut out a tone)` or `Bell (soften or boost a band)` |
| **freq** | Drag the number for 1 Hz steps, hold **Alt** for 0.01 Hz steps, or click it and type the value exactly.  The slider under it is the logarithmic overview. |
| **Q** | Width.  High Q = narrow.  Measured for a notch at 4 kHz: `Q 1` → 2505…6256 Hz, `Q 2.8` → 3370…4734 Hz (about half an octave), `Q 8` → 3767…4246 Hz.  The panel prints the width under the value. |
| **order** | 1…4: the same filter several times in a row.  A notch gets much deeper and a little wider (at 2 kHz/Q 1: 1239…3210 Hz for order 1, 751…5177 Hz for order 4); a bell multiplies its gain (order 2 of a −6 dB bell gives −12 dB). |
| **gain** | Bell only, −48…+48 dB.  Greyed out for a notch (a notch always cuts). |

Changes take effect while the music plays — no restarting, no re-encoding, no click.  Use the checkbox
in a panel's header (or `Filters` in the menu bar) to switch a single filter off temporarily, and `B`
to bypass all three at once (the settings stay as they are).

**Notch or bell?**  For tonally matched notching you want a **notch**: it removes a narrow slice and
leaves everything else alone.  A bell is for the opposite cases — softening a harsh resonance by a few
dB without a hole, or bringing back some brightness after several notches made the music dull
(a wide bell with +2 dB around 8 kHz does that).

## The curve

The plot on the right is the summed response of all three filters, 20 Hz to 20 kHz, −96…+24 dB.

* Drag a **handle** left/right to move that filter.  Hold **Alt** while dragging to change its gain
  instead (bells).
* Click a handle or a panel to select a filter; the selected panel is highlighted.
* A thin pink line marks the probe frequency, so you see exactly where the tone sits.
* The curve is drawn from the same maths the audio engine uses, so what you see is what you hear.

## Finding the frequency that bothers you

1. Play something you like, ideally with content around the region of your tinnitus.
2. In the **Probe tone** row under the filters, press the on/off box.  You hear a pure tone.
3. Set the level to something you can hear clearly but that is not unpleasant — −25 dBFS is a good
   starting point.  The level is ramped, so turning it up will not slap you.
4. Move the frequency slowly, using the arrow keys in the frequency box (1 Hz steps, **Alt** for
   0.01 Hz).  Somewhere you will notice the probe getting louder, or "sharper", or your tinnitus
   appearing to double.  That is your frequency; write it down or just leave the probe there.
5. Press **Copy to filter** — the selected filter is set to that frequency and switched on.  Now
   switch the probe off (box again) and listen: that's your music without that slice.
6. Narrow or widen with `Q`, deepen with `order`.  If the ringing still sneaks through, try order 2,
   or notch a second nearby frequency with filter 2.

Tips: match the probe level down (towards −40 dBFS) while you search — the frequency where a very
quiet tone is still audible is usually the one worth notching.  Notch on both ears if the tinnitus is
in both; the player has no per-ear filters, so notch the average of the two if they differ.
If you already know your frequency from an audiogram or an app, skip straight to typing it in.

## Presets

* `Presets` in the menu bar lists the built-in presets and everything you saved yourself; `*` marks
  what is currently active.  Built-in: **Notched Music** (notch 4000 Hz, Q 2.8, order 1) and
  **Flat (all filters off)**.
* `Save current as…` (`Ctrl+Shift+S`) stores filters, volume and probe into
  `~/.config/notchedmusic/presets/<name>.json`.  A preset with the same name as a built-in one
  replaces it in the menu.
* `Reset filters to factory preset` (`Ctrl+R`) throws your current settings away and starts from
  the built-in notch.
* Whatever you had when you closed the program is restored on the next start (it is also written to
  `~/.config/notchedmusic/last-settings.json`, and that file is what `--preset` falls back to).

## Audio

`Audio` in the menu bar lists the output devices the system reports, with the current one marked `*`;
pick another one and playback continues through it immediately.  Under `Sample rate` you can force
44100/48000/88200/96000 Hz — useful when a device behaves strangely at one rate.  The backend in use
(ALSA, PulseAudio or PipeWire through the ALSA plugin) is shown there too, and `refresh devices`
re-reads the list after you plugged something in.

`--no-sound` (or `NM_NO_SOUND=1`) runs the whole program without touching a sound device — handy over
SSH or for testing filters visually.

## Keyboard

`Space` play/pause · `Esc` stop · `←`/`→` ±5 s · `Ctrl+←`/`Ctrl+→` previous/next · `Home` to the
start · `1` `2` `3` select filter · `Up`/`Down` volume ±5 dB (`Alt` ±1 dB) · `M` mute · `B` bypass ·
`R` repeat off/all/one · `S` shuffle · `Ctrl+O` add files · `Ctrl+Shift+O` add last folder ·
`Ctrl+R` factory filters · `Ctrl+Shift+S` save preset · `Ctrl+P` playlist on/off · `Ctrl+Q` quit ·
`F1` this list in the program.

## Troubleshooting

| Symptom | What to do |
|---|---|
| No sound, status bar shows an error | The chosen device disappeared or is busy.  Pick another one in `Audio`, then `refresh devices`. |
| Sound stutters | Something else owns the device at a high priority, or the machine is loaded.  Try 48000 Hz in the `Audio` menu; the status bar shows the buffer — if it regularly drops to 0 ms you have dropouts, which the counter next to it also counts. |
| A track will not play | `--list-presets`/the error message in the status bar tells you what the decoder said.  Unusual containers (some `.m4a` with DRMs) cannot be read; everything you bought as plain MP3/AAC/FLAC works. |
| Playlist shows file names instead of titles | The background tag reader has not got there yet, or the file has no tags. |
| Window looks cramped | `Ctrl+P` hides the playlist, `View → Sliders in the filters` removes the sliders, and the filter row scrolls.  The layout is checked down to 520 × 400; the window size is remembered. |
| Everything sounds muffled | You probably have a wide bell with negative gain or several notches stacked.  Press `B` to compare with and without filters. |

## What this player deliberately does not do

It does not transcode or write to your music files, does not phone home, has no streaming services, no
library database and no visualisations.  It plays files and filters them.
