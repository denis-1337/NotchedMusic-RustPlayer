# Developing Notched Music

[← back to the README](../README.md) · [operating manual](USAGE.md)

About 10 500 lines of Rust (`src/` 8700, `tests/` 1780) plus the shell packaging.  No `unsafe` outside
`src/audio/ring.rs` (one block) and the `set_var` in a test.

## Layout

| File | Lines | Contents |
|---|---|---|
| `src/lib.rs` | 31 | module list, `VERSION`, `PROJECT_URL` |
| `src/main.rs` | 875 | argument parsing, `--selftest` (13 checks), `--report`, starts the GUI |
| `src/dsp/biquad.rs` | 500 | six RBJ designs (notch, bell, two shelves, two cuts), coefficient maths, response, −3 dB crossings |
| `src/dsp/chain.rs` | 320 | 24 biquads in series, cross-faded coefficient swaps, metering |
| `src/dsp/pump.rs` | 382 | volume ramp, probe tone (with octave glide), soft clip, peak + rms meter |
| `src/dsp/resample.rs` | 260 | polyphase resampler (windowed-sinc, Kaiser) |
| `src/dsp/mod.rs` | 424 | `Band`, `EqEngine` (6 bands × 4 sections), validation, `peak_boost_db()`, `band_signature()` |
| `src/audio/ring.rs` | 223 | lock-free SPSC float ring (the only `unsafe`), plus a read-only watcher cursor for the status line |
| `src/audio/device.rs` | 676 | cpal setup, device list, hardware period sizing, the audio callback (`AudioCore::render`) |
| `src/decode/mod.rs` | 491 | symphonia wrapper: `Decoder`, `peek`, `decode`, `expand_paths` |
| `src/player.rs` | 1407 | playlist, feeder thread, next-track prefetch, transport, presets-in-memory, status |
| `src/presets.rs` | 368 | preset JSON, user/built-in directories, "Last Settings" |
| `src/plot.rs` | 426 | the response curve widget (its own module, it is the biggest widget) |
| `src/gui.rs` | 2285 | egui window: menus, transport, playlist, filter panels, probe, dialogs, settings |

## Signal path

```
file ──decode/mod.rs──▶ f32 stereo @ file rate
                          │  dsp/resample.rs (only if the rates differ)
                          ▼
                    audio/ring.rs  ────────────────┐  (SPSC, 2 s deep, kept ≥ 0.5 s full)
      feeder thread "nm-feeder"                    │
                                                   ▼
audio callback (real time, "nm-drain" only when silent)
      dsp/pump.rs   gain ramp + probe tone + soft clip
      dsp/chain.rs  24 biquads (6 filters × up to 4 orders; a band stop always uses 2)
                                                   ▼
                    cpal output device
```

Three kinds of threads:

* **UI thread** (egui).  Reads a snapshot through `Player::status()` and `Player::tracks()`, sends
  commands.  Never touches the audio buffers.
* **Feeder thread** `nm-feeder`.  Decodes, resamples and pushes into the ring; picks the next track
  according to repeat/shuffle; reports `PlayerEvent`s.  All blocking work (decoding, seeking, file IO)
  lives here.
* **Prefetch thread** `nm-prefetch` (one per track, `Feeder::prefetch_next`).  Decodes the *next*
  track while the current one plays, so a track change does not have to wait for a whole file to be
  read — that wait used to empty the ring, which is an audible gap the dropout counter never saw.
  The result is thrown away if the output rate changed in the meantime.
* **Audio callback** (`AudioCore::render` in `src/audio/device.rs`).  Drains the ring, runs pump and
  chain, publishes meter and dropout counters.  It wants the same `Mutex<AudioCore>` the UI uses and
  *tries* first; if that fails it waits for the lock and counts itself in `counters.blocked`.  It used
  to hand out silence instead, and on ALSA that silence is what a "one short click now and then" is
  made of — an untouched buffer would even replay the previous period.  Waiting is only cheap because
  nobody holds the lock for long any more: see the counter rules below.  No allocation, no logging, no
  syscalls in the callback — `Chain::process` keeps its scratch arrays in the struct for that reason.

Two rules keep that callback out of trouble:

* **Nothing in the interface takes the audio lock to draw a frame.** Everything the status line, the
  level bar and the boost warning need per frame lives outside the mutex: `Counters` (underruns,
  missing frames, delivered, blocked, and the pump's peak/rms as bit patterns — all
  `Arc<AtomicU64>`, published by `render()` itself), a second read-only cursor on the ring
  (`Reader::watcher().buffered()`, never `read()`), and the interface's own copy of the bands
  (`dsp::chain_peak_boost_db`, `Player::probe_limit` as a plain field).  `tests/test_contention.rs`
  fails the moment a status read waits for the mutex.
* **Decoding is not allowed to outrank audio.** `Feeder::run()` and the `nm-prefetch` thread call
  `setpriority(PRIO_PROCESS, 0, 10)`: a whole-file decode from a spinning disk or a network share is
  bursty and allocates hundreds of megabytes, and at the default priority it sits right next to the
  audio thread.

In `--no-sound` mode there is no cpal stream at all; a thread `nm-drain` pulls
the ring with the same code path at wall-clock speed, so the silent mode exercises the real engine.
`AudioCore::render` does not burst when it is paused or the ring is empty — it resets its clock
instead, which is what keeps the timeline honest in silent mode.

## Notes on the maths

**Biquads** (`src/dsp/biquad.rs`) are the classic RBJ cookbook formulas — notch, bell, low shelf, high
shelf, low cut (electrically a high-pass) and high cut (a low-pass) — normalised to `a0 = 1`, stored as
`[b0, b1, b2, a1, a2]`, implemented as direct form II transposed:

```rust
y  = c[0]*x + st[0];
st[0] = c[1]*x - c[3]*y + st[1];
st[1] = c[2]*x - c[4]*y;
```

* `f64` throughout the DSP, `f32` at the buffer edges.
* **Rust's `f64::sin_cos()` returns `(sin, cos)`** — deconstructing it the other way round gives a
  response curve that looks flat and costs a day.  See the comment at `src/dsp/biquad.rs:112`.
* Frequency limits: `MIN_F0_RATIO = 1e-6`, `MAX_F0_RATIO = 1 - 1e-3` of Nyquist, `Q` clamped to
  0.05…200, gain to ±48 dB.  `Coefs::max_pole_radius()`/`check_stable()` reject anything that would
  blow up; validation happens *before* a band is stored, so a definition and its sound can never drift
  apart.
* `response_db()` is evaluated on the unit circle by hand (`z⁻ᵏ = cos(kw) − j·sin(kw)`), which is why
  no complex-number crate is needed.  A notch at its own frequency comes out at −297 dB, i.e. a
  numerical zero.
* Because of the bilinear transform the realised −3 dB width is not exactly `f0/Q`; `crossings_db()`
  measures it on the designed coefficients and the GUI prints that, not the formula.
* **A shelf carries its gain constant inside the analogue prototype, not outside.**  With
  `A = 10^(gain/40)` and `k = tan(π f0/fs)`, the low shelf is the bilinear image of
  `A(s² + a_z s + A)/(A s² + a_p s + 1)` and the high shelf of `A(A s² + a_z s + 1)/(s² + a_p s + A)`.
  Put a `1` where the `A` belongs and the shape silently turns into a bell that is flat at both ends:
  measured response at f0 was +2.25 dB for a +9 dB shelf and the half-gain point sat at 0.67·f0.  With
  the right prototype the half-gain point *is* f0, at every rate and every gain — which is what
  `--selftest` and the test `every_shape_sits_on_its_frequency_at_every_rate` now assert for ten rates
  from 8 to 192 kHz.
* The band's `q` doubles as a shelf's *slope*: `shelf_damping()` maps it to `S = q/0.7071` (clamped to
  0.1…8) and gives pole and zero the same damping, so `q 0.707` is the textbook S = 1 shelf.
* **Band stop for TMNMT** (`biquad::bandstop_sections`, `bandstop_edges`): a fourth-order Butterworth
  band stop as exactly two cascaded biquads, asked for by centre frequency and bandwidth in octaves
  (`MIN_BW_OCT 0.05 … MAX_BW_OCT 6.0`, panel 0.25…1.5, `DEFAULT_BW_OCT 0.5`).  The two −3 dB points are
  defined in the digital domain as `flow = fc·2^(−bw/2)` and `fhigh = fc·2^(+bw/2)` and then prewarped
  (`bl = tan(π·flow/fs)`, `bh = tan(π·fhigh/fs)`, `B = bh − bl`, `w0² = bl·bh`), which makes the *measured*
  edges exactly −3.01 dB instead of the few dB the analog-definition shortcut loses on a wide band.
  The two sections are the two roots of the Butterworth line `s² + c₁s + w0²` with
  `c₁ = B(1+i)/√2`; each section is `(s² + w0²)/(s² − 2σs + W)`, i.e. the zeros are put at ±fc by hand
  and only the pole pair comes from the root, with section gain `g = √W/w0` so the passband stays at
  0 dB.  Three traps in that, all of them hit here:
  * the constant term of a section is `W = |r|²`, **not** `w0²` — using `w0²` puts a pole outside the
    unit circle and `check_stable()` rightly refuses it (`filter is unstable: pole radius
    1.000930626736707 > 1`, which is what a preset once showed in the status line);
  * the two sections must both be taken from the *same* quadratic's conjugate root pair; picking one
    root from each of the two quadratics yields two identical sections and a response that is not a
    stop band;
  * `b0 == b2` is the check for minimal phase (zeros at ±fc), and the analytic reference to compare
    against is `|H|² = 1/(1+Ω⁴)` with `Ω = Bω/|ω² − w0²|` — its reciprocal describes a band *pass* and
    will make a correct implementation look wrong.
  The order is fixed at two stages, so the panel shows no `order` and no `gain`; `Band::uses_bw()` is
  what the GUI asks instead of `uses_q()`.  "24 dB per octave" is the slope of the *prototype* near the
  band edge: the realised digital skirt is far sharper (−3.01 dB at the edge, −1.2 dB a twelfth of an
  octave out, −0.05 dB half an octave out at 0.5 octaves), which the tests assert as measured numbers
  rather than as the textbook figure.
* **A band stop cannot be asked for the impossible.**  `Band::freq_ceiling(limit)` returns the highest
  centre frequency that still leaves its upper edge under the limit
  (`limit / 2^(bw/2)`, 10 Hz floor); every other shape just gets `limit`.  `EqEngine::fit_bands`,
  `Player::apply_preset` and the panel's `DragValue`/`÷2`/`×2` all use it, so a preset written on a
  192 kHz machine loads on an 8 kHz output with the stop pulled down to a buildable centre instead of
  failing with "filter is unstable".
* `EqEngine::peak_boost_db()` sweeps the whole chain and reports the biggest lift.  Above ~6 dB the
  soft clipper starts folding peaks and the panel says so in the filter area — the honest answer to
  "it crackles sometimes" is often simply that six bands of boost do not fit into ±1.0.

**Live filter changes** (`src/dsp/chain.rs`).  Swapping coefficients, or clearing a filter's state,
audibly clicks.  What works is cross-fading the **result**: each section keeps the old coefficients and
the old state next to the new ones, runs both paths and mixes `yo + (yn − yo) * a` over
`FADE_SEC = 0.006` s.  The new path starts from the old state (copying the state in is exactly what
prevents the click).  This was tried with coefficient interpolation first and that does *not* help —
the zero of a notch moves instantly.

**Pump** (`src/dsp/pump.rs`): volume, probe amplitude and probe frequency follow their target with a
one-pole ramp (`1 − exp(−1/(0.005·fs))`, i.e. ~5 ms; 20 ms for the frequency, so an octave button
cannot click), applied per frame, not per sample.  The probe is a **cycles** accumulator
(`phase += f/fs`, wrapped by `floor`) that is multiplied by 2π only when the sample is computed.  The
first version added `2π·f/fs` to a counter that was then wrapped with `floor()` *and* multiplied by 2π
again, which played every probe tone 2π times too high: 1 kHz came out as 6283 Hz, at every rate.  The
frequency is clamped per rate (`probe_limit(fs)` = 95 % of Nyquist, capped at 24 kHz), so on an 8 kHz
output the highest tone is 3.8 kHz instead of an alias.  `ProbeSettings::level_db` is what arrives at
the *output*, because the tone is mixed in behind the filter chain: a notch can never swallow the tone
that is being measured, and the tone keeps playing while the player is stopped — `active` gates the
music path only, never the probe.  Soft clip
`knee + (1 − knee)·tanh((|x| − knee)/(1 − knee))` with `knee = 0.92` by default (0 = hard clip) keeps
a hot bell from crackling.

**Resampler** (`src/dsp/resample.rs`): 64-phase polyphase bank from a windowed sinc,
`CROSSINGS = 24` zero crossings per side (48 taps per phase), Kaiser window β = 9, passband kept to
91 % of the lower Nyquist, single global normalisation so a low tone passes with unit gain.  The read
position moves by `rate_in / rate_out` — writing `rate_out / rate_in` there makes a 44.1 kHz file play
8.8 % too fast, and that was a real bug.  `push()` only emits frames whose whole 48-tap window is
available, `flush()` runs the tail out.

## Notes on the libraries

*eframe/egui 0.37.* The GUI is immediate-mode, which is why there is no Qt and no system dependency.
Things that are not obvious:

* `SidePanel`/`TopBottomPanel` are gone; everything is `egui::Panel::left/right/top/bottom`.
* `eframe::App` has `ui()` (required) and optional `logic()`; `update()` no longer exists.
* `Ui::checkbox(&mut bool, text)` — bool first.
* Menus close with `ui.close()`.
* `egui::epaint::PathStroke` for stroked polylines; `Painter::text` takes `impl ToString`.
* No `Window::modal`; plain `Window` + a `bool` is enough here.
* Standard font has no `←→↑↓●` glyphs — the UI uses ASCII arrows and `*`.  `≈ ± ·` do exist.
* A top or bottom `Panel` **does not grow with its content**: `Panel::outer_size` falls back to a
  single `interact_size` plus the frame margin and clips the rest away without a word, so a two-row
  transport or status line needs `Panel::default_size(…)`.  `paint()` derives that height from
  `Frame::side_top_panel(style)` + `spacing.interact_size.y` and hands the same `tight` flag into
  `transport(ui, tight)` / `status_bar(ui, tight)` so content and height cannot drift apart.
* `Settings` carries `#[serde(default)]` on purpose: an older `settings.json` lacks the newer keys
  and must still load, otherwise device, window size and last folder are silently lost.
* `--shot` (screenshot mode) uses `ctx.request_screenshot(…)`.  A window the compositor considers
  invisible gets no frames at all, so the mode also sends `ViewportCommand::RequestPaintWhileHidden`,
  `request_repaint()` and `with_always_on_top()`, and takes the shot after **3** frames rather than
  dozens.  Under Wayland that callback never fires on a real desktop, so local documentation shots go
  through the X11 back end: `WAYLAND_DISPLAY= DISPLAY=:0 notched-music --no-sound --size 1400x900
  --shot docs/oberflaeche.png`; CI uses `xvfb-run` instead.
* A `ComboBox` measures itself against its **longest entry**.  A filter-kind menu offering "High shelf
  (treble up/down)" made every panel wider than a 520 px window and pushed the whole filter group over
  the window edge; the entries now use the short kind names and put the explanation in
  `on_hover_text`.
* Widths in egui are **requests, not limits**, and two things follow.  `Ui::set_max_width(…)` only
  sets the placer's wrapping width — `max_rect`, `available_width()` and
  `available_rect_before_wrap()` stay as they were, so it does not shrink a `ScrollArea` or a
  `Frame`.  And `containers/scroll_area.rs` sizes the non-scrolling axis with
  `inner_size[d].max(content_size[d])`, so a `ScrollArea::vertical()` always becomes as wide as its
  widest row and `ScrollArea::max_width(…)` is overruled by that content.  The only thing that helps
  is narrower content: a `Frame::group` adds its inner margin on top of what its content wants, and a
  `Slider` takes `spacing.slider_width` when it is not given a size, so `probe_panel` now receives the
  panel width and derives both slider widths from it.
* `Ui::columns(n, …)` divides its own `available_width()` — a width handed in by the caller is
  ignored.  `filter_columns(width, height, sliders)` decides the column count: 2 in the compact mode,
  otherwise **6 in one row whenever the window is shorter than `TALL_ENOUGH_FOR_TWO_ROWS = 780` px**
  (two rows of panels plus a readable curve is more height than the small target screens have), 6 above
  3·410 px, else 3; `filters_per_row()` is the same function with an infinite height and is what the
  tests use.  Each column is capped with `column.set_max_width(column.available_width())`, and the
  scroll area is handed `central_w - 14.0`.
* The curve and the filter area split the remaining height by a **measured** number, not a fixed share:
  the filter scroll area records `content_h = ui.min_rect().height()` after drawing panels and probe
  row into `App::filter_h`, and the next frame gives the plot `room − filter_h − 14` (clamped to
  70…0.78·room).  Two traps: `ScrollArea`'s `inner_rect.height()` is the *clipped viewport*, so using it
  makes the measurement circular and leaves a dead strip under the filters; and the panels must be told
  the height of the whole area (`room`), never what is left under the curve, or the two feed back into
  each other and the layout flips between frames.
* A panel row that is wider than its column is **clipped**, not wrapped: `Ui::horizontal` never wraps.
  The octave buttons and Q therefore live in one `horizontal_wrapped` row that is only combined when
  `width / per_row >= 160` px, and on a narrow panel the frequency field drops its " Hz" suffix and its
  second decimal.  What a narrow panel does *not* draw at all: the gain row of a shape that has no gain
  (a disabled slider used to cost a whole row in six of the seven shapes).
* Painting the response plot is the most expensive thing this window does: up to 4000 points per
  curve, six curves plus their sum, each point a biquad cascade on the unit circle.  `plot::Curves`
  caches the dB values and only maps them to pixels again; its key is
  `dsp::band_signature(bands, sample_rate)` mixed with the *point count*, not the pixel width,
  because `freq_at_step()` is width-independent.  Six hot bands at 1400 × 900 measured 0.692 ms per
  painted frame before the cache and 0.220 ms after, and no frame allocates a curve any more.
* A log grid of ~1230 points **misses narrow holes**: a Q 8 notch at 4 kHz is −285.7 dB deep, but the
  nearest grid point was 4007.76 Hz and the drawn depth was −29.8 dB — the same filter looked ten times
  shallower at 4 kHz than at 440 Hz, which is exactly how it was reported by a user.  `plot::step_of()`
  plus `Curves::anchor()` therefore force every enabled filter's own centre frequency (and both
  `bandstop_edges()` of a band stop) onto the closest sample.  Same at the audio side:
  `amp_at()`-style measurements must use a window with an exact number of periods, and
  `EqEngine::process(&mut buf, frames)` counts **frames**, so handing it half of the buffer's frame
  count filters half of it twice and leaves the other half raw.
* Because of all that, a container's plain **background** rectangle can still hang a few pixels past
  the window edge while everything inside it is fine: the background is painted over the container's
  full extent and egui clips it at the window, so nothing is lost.  `tests/test_layout.rs` therefore
  separates the two — text and widgets with a border must stay inside (measured worst: 0.0 px of text,
  0.5 px of separator stroke, which is half of a full-width separator's own stroke), a plain background
  gets a tolerance (worst measured 9.2 px at 520 × 400 in the widest state, the compiled factory
  preset with its long shape names; the test allows 24 px so a real regression still fails).

*cpal 0.18.* `SampleRate` is a plain `u32`; there is no `BuildError`/`OpenError` split any more, all
errors are `cpal::Error`.  Rate selection has to go through `SupportedStreamConfigRange::contains_rate`
and `with_sample_rate` (`choose_config` in `src/audio/device.rs` scores F32 and stereo).  The
**buffer size** turns out to matter more than it looks: taking `SupportedBufferSize::Range{min, …}`
gave the driver's minimum, 64–96 frames (~2 ms), i.e. 500–750 callbacks per second and a good chance
that one of them loses a scheduling fight.  `buffer_for(cfg.buffer_size(), rate, buffer_ms)` now asks
for `buffer_ms` (default 20 ms = 960 frames at 48 kHz) clamped into the device's range, reachable from
the `Audio` menu and `--buffer-ms` (0/5/10/20/40/80/160 ms).  Measured with the busy-window test,
which holds the core lock for 3 ms every 70 ms on purpose: 1 ms period → 35 callbacks refused to wait,
5 ms → 16, 20 ms → 3, and no dropouts in any of the three runs.  With the interface off the lock (see
`test_contention.rs`) the same test at 2 ms, 20 ms and with files from a network share reports
0 dropouts and 0 waiting callbacks.  Device ids
(`alsa:pulse`, `alsa:hw:0,0`, …) are `Display` only — there is no `FromStr` — so the device picker
matches by full id, by the part after the last `:`, or by a substring of the display name.
Enumerating devices makes ALSA/JACK/OSS print their complaints to stderr; `QuietStderr` (fd 2 pointed
at `/dev/null` for the duration) keeps that out of the terminal.

*symphonia 0.6.* `MediaSource` exists for `std::fs::File` only (no `BufReader`).  The probe returns the
`Box<dyn FormatReader>` directly.  `next_packet()` gives `Ok(None)` at the end, `ResetRequired` means
the track list changed.  `copy_to_slice_interleaved()` converts to `f32` on the way out.  Tag names are
`StandardTag::TrackTitle/Artist/Album/…`, and the enum is `#[non_exhaustive]`.  Duration comes from
`track.num_frames / sample_rate`; `decode::peek()` reads only that plus the tags, which is what fills
the playlist in the background without decoding whole albums.

## Building

```bash
cargo build                      # debug
cargo build --release            # release (LTO, single codegen unit, stripped)
./build.sh                       # release + dist/*.tar.gz + dist/*.run (+ AppImage if possible)
./build.sh --offline             # same, without network
CARGO_TARGET_DIR=/tmp/t cargo build   # building on a network share is very slow
```

`cargo clippy --offline --all-targets` is clean; keep it that way.  Do **not** run
`cargo clippy --fix` blindly — it once rewrote an index loop in the resampler into an `enumerate()`
over the whole flat polyphase table, which compiles, is idiomatic, and is wrong.  Run the tests after
any automatic fix.

## Testing

```bash
cargo test                                      # everything, no music needed
NM_TEST_MUSIK=/path/to/music cargo test         # decode tests against real files
NM_TEST_MUSIK=/path/to/music cargo test --release
```

49 tests: `tests/test_dsp.rs` (biquad against analytic values for **all seven shapes at ten sample
rates**, chain == direct cascade, live switching stays click-free, switching a +12 dB low shelf never
steps more than 0.09 per frame, the six-band chain at maximum boost stays finite and inside the
clipper, the band stop's −3 dB edges against the octave formula, its depth, `b0 == b2`, exactly two
sections, its refusal to be designed without a bandwidth, and the tone inside its band really vanishing
through the engine, `freq_ceiling()` buildable at every rate and bandwidth, the probe tone playing the
frequency it claims at every rate, octave buttons clamping below Nyquist, resampler length and
aliasing, impossible filters refused), `tests/test_ring.rs` (a track
change really throws away what was still buffered, only a starved stream counts as a dropout, the
buffer really is 2 s with 0.5 s kept in reserve),
`tests/test_presets.rs` (factory preset, JSON round trip, tolerant loading, broken file reported, last
settings file), `tests/test_decode.rs` (header peek, full decode length, "audio actually moves",
chunk-wise reading, seeking, unsupported files, error messages — skipped when no music is configured),
`tests/test_player.rs` (factory preset is live, filters survive an output change, bad bands are
reported without a sound device, a band stop preset written on a faster machine is pulled to a
buildable centre on a slower one), `tests/test_layout.rs` (stated minimum window size, the column rule
at short and tall heights, and rendering 470 × 330 up to 1400 × 900 without painting content past the
edge), `tests/test_contention.rs` (the status line may never wait for the
audio mutex, the level numbers come out of the callback, the boost warning is computed from the
interface's band mirror, and six seconds of interface work while real music plays leaves zero dropouts
and zero waiting callbacks), `tests/test_output.rs` (three seconds through the real device with
zero dropouts, plus the busy-window test described above; both skip on machines without a device).

`--selftest` runs the same checks as 14 numbered steps without a test harness, and is what CI runs
first: shapes per rate, the band stop per rate (two sections, both edges, depth), probe
frequency/level per rate, probe past player and filters, honest dropout counting.  `--report` prints
the numbers the README quotes, including one row per sample rate for all seven shapes (`cut at f0`
−3.01 dB, `shelf at f0` exactly half the set gain, `stop at fc` for the band stop), the band stop's
edge and depth table for 0.25…1.5 octaves, and the highest probe frequency each rate allows.

**Dropout accounting** (`AudioCore::render`): a block that got less than it asked for counts as an
underrun once at least two blocks have been delivered since the last `reset()`.  Counting only
*partially* filled blocks, as earlier versions did, hides the loudest kind of hole — a block that
found the ring completely empty — which is why people heard dropouts that the status line never
showed.  Cold starts, seeks and track changes stay uncounted, because those gaps are expected.

### Measuring the real output (loopback)

The end-to-end proof that the filter reaches the audible signal, done with a PipeWire null sink.  The
same recording proves the other half: with the probe tone on 1 kHz and a notch at 1 kHz, the tone stays
at its own level, because it is mixed in after the chain.

```bash
pactl load-module module-null-sink sink_name=nmloop sink_properties=device.description=NmLoopback
ffmpeg -v error -f pulse -i nmloop.monitor -t 9 -ac 2 -ar 48000 -c:a pcm_s16le /tmp/rec.wav &
PULSE_SINK=nmloop notched-music --device pulse --preset "Notched Music" /tmp/stim.wav
```

`/tmp/stim.wav` is a two-tone file (1 kHz and 4 kHz, both −14 dBFS).  Result: the 1 kHz reference stays
at −14.02 dBFS while the notched 4 kHz tone falls to −123.63 dBFS.  When you do this yourself: record
with `-c:a pcm_s16le` (a Python `wave` reader cannot open f32 WAVs) and keep the analysis window an
integer number of periods, otherwise the measurement is dominated by spectral leakage.

## Packaging

`build.sh` produces `dist/notched-music-<version>-linux-<arch>/` and packs it twice: a `.tar.gz` and a
`.run` that is the same tar.gz behind a shell header (`tail -n +<line> "$0" | tar xzf -`; the header
counts its own lines, so the payload offset is baked in at build time).  It is meant to be run as
`sh file.run`: downloads arrive without an executable bit, and a header that starts with `#!/bin/sh`
then still works.  The header also checks `gzip -t` on its own payload, because a copy through a chat
program arrives truncated and fails confusingly otherwise.  It re-`chmod`s the two scripts it
unpacks, for the same reason.
The folder also gets a generated `notchedmusic.desktop`, the SVG icon, `install.sh` (links
`~/.local/bin/notched-music`, installs the menu entry with an absolute `Exec`, `--uninstall` reverses
it) and `README-FIRST.txt`.  `install.sh` is plain POSIX shell, so its tests compare with `=` and not
`==`: on Debian and Ubuntu `/bin/sh` is dash, which does not know `==`, and with that written here
`--check` installed instead of only reporting.  CI calls it as `sh install.sh --check` to keep that
honest.  Stale `dist/notched-music-*` of an older version are deleted (everything carrying the current
version number stays — the archives say `linux-x86_64`, the AppImage only `x86_64`), otherwise the old
build is the one that ends up on the next machine.

An AppDir is assembled when `mksquashfs` exists and an AppImage when `appimagetool` does — GitHub
Actions installs both, a normal desktop usually does not have them.  Two traps live here:

* `AppRun` is what the runtime execs, so its first line has to be a shebang.  An earlier `build.sh`
  prepended a stray `2` to it, so every image died with `Exec format error`; nothing noticed, because
  nothing ran the image.  `build.sh` now runs what it built (`--version`, then with
  `APPIMAGE_EXTRACT_AND_RUN=1`) and refuses to finish if neither starts.
* The runtime is a separate binary inside the image, and the archived AppImageKit one needs
  `libfuse2`, which Arch and CachyOS no longer ship — the image then stops with
  `dlopen(): error loading libfuse.so.2`.  CI therefore uses the maintained
  `AppImage/appimagetool` and does **not** install `libfuse2`, so the build machine is in the same
  situation as the machine that reported the bug.  `--appimage-extract` and
  `APPIMAGE_EXTRACT_AND_RUN=1` are the fallbacks for a user whose machine cannot mount anything.
* `.DirIcon` has to be a **PNG**: appimagetool rejects an SVG there ("SVG is hard to parse") and will
  soon refuse to build at all, so `packaging/notchedmusic.png` is checked in next to the SVG.  It is
  generated, not drawn by hand: `rsvg-convert -w 256 -h 256 packaging/notchedmusic.svg -o
  packaging/notchedmusic.png`.
* AppStream metadata is validated during the build, and the validator is fussy: the file must be
  `usr/share/metainfo/<component-id>.appdata.xml`, the component id must be reverse-domain
  (`io.github.denis_1337.notchedmusic.desktop`) and a desktop file with that same name has to exist in
  `usr/share/applications`, otherwise appstreamcli reports `desktop-file-not-found` and appimagetool
  stops.  Inside the AppDir the desktop entry therefore carries the rdns name while the tarball keeps
  the plain `notchedmusic.desktop` that `install.sh` has always installed.
* `appimagetool` downloads its runtime from GitHub, so a machine without network cannot build an
  AppImage: `./build.sh --no-appimage` produces the tarball and the `.run` and says so.  A failing
  `appimagetool` is an error and not a shrug — a silent skip is how a release page ended up with
  nothing to test.

The binary itself needs only `libasound` from the system, which is why one archive runs on any
glibc-based x86-64 distribution.

## CI

`.github/workflows/ci.yml`: stable Rust on `ubuntu-latest`, `apt` for `libasound2-dev` and the
libraries egui needs at runtime (deliberately **no** `libfuse2`), then `cargo clippy -- -D warnings`,
`cargo test`, `cargo run --release -- --selftest`, `cargo run --release -- --report`, `./build.sh`,
and `dist/*` as an artifact.  Afterwards the pipeline runs every artifact the way a user would: the
unpacked binary with `--selftest`, `install.sh --check`, `sh dist/*.run` into a scratch directory, and
the AppImage with `--version`, `--selftest` and a screenshot under xvfb.  The documentation pictures
come from the same pipeline: `--shot` at 1400 × 900, at 1800 × 1128 and with the `TMNMT band stop`
preset at 1150 × 720, giving `docs/oberflaeche.png`, `docs/filter_und_probenton.png` and
`docs/tmnmt_band_stop.png`; the small sizes 900 × 620, 520 × 400 and 470 × 330 are rendered as well, so
a layout regression arrives as a picture instead of as a bug report.  A tag push runs the same
pipeline, which is what produces the release files.  There is no audio device in the runner, so the
tests that want one step aside instead of failing.

## Where this implementation comes from

This repository is the only one; it replaced an earlier prototype that used the same maths.
What stayed compatible on purpose: the preset JSON (`schema: 1`, bands with
`kind/freq/q/gain_db/order/enabled`, plus `bw_oct` for a band stop which defaults to 0.5 when the field
is missing), so files already sitting in `~/.config/notchedmusic/presets/`
still load, and the notion of a "Last Settings" state written on a 900 ms debounce.  A file with three
bands is still fine: `Preset` carries a `Vec<Band>` and the missing bands are added as disabled.
What is deliberately different now: no ffmpeg (the decoder is built in), egui instead of a toolkit
with system packages (hence ASCII-only labels), the device list comes from ALSA rather than
PulseAudio, and settings live in `settings.json` *and* `last-settings.json` instead of a
registry-style store.
