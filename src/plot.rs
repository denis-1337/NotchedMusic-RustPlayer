// SPDX-License-Identifier: Apache-2.0
//! Frequency-response plot: six filter curves, the sum of them, and handles
//! you can drag with the mouse.
//!
//! The horizontal axis is logarithmic (20 Hz … 20 kHz, or Nyquist when the
//! device runs at a lower rate), the vertical axis is linear in dB.

use egui::{
    Align2, Color32, FontId, Pos2, Rangef, Rect, Response, Sense, Stroke, Ui, Vec2, pos2, vec2,
};

use crate::dsp::biquad::{self, Coefs};
use crate::dsp::{Band, N_BANDS, band_signature};

/// Left edge of the frequency axis.
pub const F_MIN: f64 = 20.0;
/// Right edge of the frequency axis (limited by Nyquist at low rates).
pub const F_MAX: f64 = 20_000.0;
/// Bottom of the dB axis.
pub const DB_MIN: f64 = -96.0;
/// Top of the dB axis.
pub const DB_MAX: f64 = 24.0;

/// Curve colours, index = filter number.
pub fn band_color(index: usize) -> Color32 {
    const PALETTE: [(u8, u8, u8); N_BANDS] = [
        (90, 170, 250),
        (120, 220, 140),
        (240, 170, 90),
        (250, 120, 140),
        (170, 140, 250),
        (110, 220, 220),
    ];
    let (r, g, b) = PALETTE[index % PALETTE.len()];
    Color32::from_rgb(r, g, b)
}

/// Coefficients of a band at this rate, designed **once** per frame.  The curve
/// loop would otherwise design (and allocate) a filter for every pixel of every
/// band, which is what makes a big window crawl.
fn prepared(band: &Band, sample_rate: f64) -> Vec<Coefs> {
    band.coefs(sample_rate)
        .unwrap_or_else(|_| vec![Coefs::IDENTITY])
}

/// The frequency of sample `s` out of `steps`, on the logarithmic axis.
///
/// Independent of the pixel width on purpose: that is what makes the cached
/// curve usable when the window is resized.
fn freq_at_step(s: usize, steps: usize, sample_rate: f64) -> f64 {
    let fhi = f_max_for(sample_rate);
    let t = s as f64 / (steps.saturating_sub(1)).max(1) as f64;
    F_MIN * (fhi / F_MIN).powf(t)
}

/// Which sample point is nearest to `freq`, or `None` outside the drawn range.
fn step_of(freq: f64, steps: usize, sample_rate: f64) -> Option<usize> {
    let fhi = f_max_for(sample_rate);
    if !freq.is_finite() || freq < F_MIN || freq > fhi {
        return None;
    }
    let t = (freq / F_MIN).ln() / (fhi / F_MIN).ln();
    let i = (t * (steps.saturating_sub(1)).max(1) as f64).round();
    Some(i.clamp(0.0, (steps.saturating_sub(1)) as f64) as usize)
}

/// The curves of the plot, kept between frames.
///
/// Recomputing them is the most expensive thing this window does: up to 4000
/// points per curve, six curves plus their sum, each point a biquad cascade
/// evaluated on the unit circle.  Nothing in them moves until a band, the
/// sample rate or the number of points moves, so they are computed once and
/// only mapped to pixels afterwards.  A window that repaints sixty times a
/// second must not spend its time there: the busier this thread is, the more
/// often the sound card is told to wait.
#[derive(Default)]
pub struct Curves {
    sig: u64,
    coefs: Vec<Vec<Coefs>>,
    per_band: Vec<Vec<f64>>,
    combined: Vec<f64>,
}

impl Curves {
    pub fn new() -> Self {
        Self::default()
    }

    fn refresh(&mut self, bands: &[Band; N_BANDS], sample_rate: f64, steps: usize) {
        let mut sig = band_signature(bands, sample_rate);
        sig ^= (steps as u64).wrapping_mul(0x0000_0100_0000_01b3);
        if sig == self.sig && self.per_band.len() == N_BANDS && self.combined.len() == steps {
            return;
        }
        self.sig = sig;
        self.coefs = bands.iter().map(|b| prepared(b, sample_rate)).collect();
        self.per_band = self
            .coefs
            .iter()
            .map(|c| {
                (0..steps)
                    .map(|i| {
                        biquad::cascade_response_db(
                            c,
                            freq_at_step(i, steps, sample_rate),
                            sample_rate,
                        )
                    })
                    .collect()
            })
            .collect();
        self.combined = (0..steps)
            .map(|i| {
                let f = freq_at_step(i, steps, sample_rate);
                let mut db = 0.0;
                for (band, c) in bands.iter().zip(self.coefs.iter()) {
                    if band.enabled {
                        db += biquad::cascade_response_db(c, f, sample_rate);
                    }
                }
                db
            })
            .collect();
        self.anchor(bands, steps, sample_rate);
    }

    /// Put each band's own frequency (and for a band stop its two −3 dB points)
    /// onto the nearest sample point.
    ///
    /// Without this the drawn depth of a notch depends on where the grid happens
    /// to fall, and that looks like a fault in the filter: a Q 8 notch is more
    /// than 200 dB deep at *any* centre frequency, but a 1230-point log grid
    /// samples 4 kHz at 4007.8 Hz and only shows −30 dB there, while the same
    /// notch at 440 Hz lands nearer its own sample and shows −46 dB.  One sample
    /// moved by at most half a grid step — a fraction of a pixel — is what makes
    /// the picture show the real bottom instead.
    fn anchor(&mut self, bands: &[Band; N_BANDS], steps: usize, sample_rate: f64) {
        for (bi, band) in bands.iter().enumerate() {
            if !band.enabled {
                continue;
            }
            let mut points = vec![band.freq];
            if band.kind.uses_bandwidth() {
                let (lo, hi) = biquad::bandstop_edges(band.freq, band.bw_oct);
                points.push(lo);
                points.push(hi);
            }
            for f in points {
                let Some(i) = step_of(f, steps, sample_rate) else {
                    continue;
                };
                self.per_band[bi][i] = biquad::cascade_response_db(&self.coefs[bi], f, sample_rate);
                let mut db = 0.0;
                for (other, c) in bands.iter().zip(self.coefs.iter()) {
                    if other.enabled {
                        db += biquad::cascade_response_db(c, f, sample_rate);
                    }
                }
                self.combined[i] = db;
            }
        }
    }

    /// Total response at one frequency, for the read-out on hover.
    pub fn response_at(&self, bands: &[Band; N_BANDS], freq: f64, sample_rate: f64) -> f64 {
        let mut db = 0.0;
        for (band, c) in bands.iter().zip(self.coefs.iter()) {
            if band.enabled {
                db += biquad::cascade_response_db(c, freq, sample_rate);
            }
        }
        db
    }
}

fn f_max_for(sample_rate: f64) -> f64 {
    (sample_rate * 0.5).clamp(F_MIN * 4.0, F_MAX)
}

fn x_of(freq: f64, w: f32, sample_rate: f64) -> f32 {
    let fhi = f_max_for(sample_rate);
    let t = (freq / F_MIN).ln() / (fhi / F_MIN).ln();
    (t.clamp(0.0, 1.0) as f32) * w
}

fn freq_of_x(x: f32, w: f32, sample_rate: f64) -> f64 {
    let fhi = f_max_for(sample_rate);
    let t = (x / w.max(1.0)).clamp(0.0, 1.0) as f64;
    F_MIN * (fhi / F_MIN).powf(t)
}

fn y_of(db: f64, h: f32) -> f32 {
    let t = (db - DB_MIN) / (DB_MAX - DB_MIN);
    (1.0 - t.clamp(0.0, 1.2)) as f32 * h
}

fn db_of_y(y: f32, h: f32) -> f64 {
    DB_MIN + (1.0 - (y / h.max(1.0)) as f64) * (DB_MAX - DB_MIN)
}

/// Round a frequency to a sensible display value.
pub fn fmt_freq(freq: f64) -> String {
    if freq >= 10_000.0 {
        format!("{:.2} kHz", freq / 1000.0)
    } else if freq >= 1000.0 {
        format!("{:.3} kHz", freq / 1000.0)
    } else {
        format!("{:.2} Hz", freq)
    }
}

/// Grid lines worth labelling.
fn major_freqs(fhi: f64) -> Vec<f64> {
    let all = [
        20.0, 30.0, 50.0, 70.0, 100.0, 200.0, 300.0, 500.0, 700.0, 1000.0, 2000.0, 3000.0, 5000.0,
        7000.0, 10_000.0, 15_000.0, 20_000.0,
    ];
    all.into_iter().filter(|f| *f <= fhi).collect()
}

/// Draw the plot.
///
/// `on_change` receives `(band, frequency, gain_db)` while a handle is dragged
/// and is the only way the widget talks back.  `on_select` fires when the user
/// clicks near a curve.
#[allow(clippy::too_many_arguments)]
pub fn show(
    ui: &mut Ui,
    size: Vec2,
    sample_rate: f64,
    bands: &[Band; N_BANDS],
    curves: &mut Curves,
    probe_freq: Option<f64>,
    selected: usize,
    drag: &mut Option<usize>,
    on_change: &mut dyn FnMut(usize, f64, f64),
    on_select: &mut dyn FnMut(usize),
) -> Response {
    let (response, painter) = ui.allocate_painter(size, Sense::click_and_drag());
    let rect = response.rect;
    // Everything is painted inside `rect` and clipped to it, so the curve and the
    // handles get an inset: a handle sitting exactly on the right edge would else
    // be drawn as a half circle.
    let inset = 9.0;
    let (w, h) = ((rect.width() - 2.0 * inset).max(10.0), rect.height());
    let fhi = f_max_for(sample_rate);

    // Background.
    painter.rect_filled(rect, 0.0, Color32::from_rgb(18, 20, 24));

    // Grid.
    let grid = Color32::from_gray(52);
    let grid_soft = Color32::from_gray(38);
    let text = Color32::from_gray(150);
    let font = FontId::proportional(11.0);
    for db in (-96i32..=24).step_by(12) {
        let y = rect.top() + y_of(db as f64, h);
        let stroke = if db == 0 {
            Stroke::new(1.0, grid)
        } else {
            Stroke::new(1.0, grid_soft)
        };
        painter.hline(Rangef::new(rect.left(), rect.right()), y, stroke);
        // The -96 line is the bottom edge itself, so its number goes above it —
        // below there is nothing but the window border.
        painter.text(
            pos2(rect.left() + 3.0, (y + 1.0).min(rect.bottom() - 12.0)),
            Align2::LEFT_TOP,
            format!("{db}"),
            font.clone(),
            text,
        );
    }
    for f in major_freqs(fhi) {
        let x =
            (rect.left() + x_of(f, w, sample_rate)).clamp(rect.left() + 14.0, rect.right() - 18.0);
        painter.vline(
            x,
            Rangef::new(rect.top(), rect.bottom()),
            Stroke::new(1.0, grid_soft),
        );
        let label = if f >= 1000.0 {
            format!("{} k", (f / 1000.0) as i32)
        } else {
            format!("{}", f as i32)
        };
        // Only a few of the grid lines carry text, otherwise the labels
        // collide with each other and with the dB numbers.
        if !matches!(
            f,
            50.0 | 100.0 | 200.0 | 500.0 | 1000.0 | 2000.0 | 5000.0 | 10_000.0 | 20_000.0
        ) {
            continue;
        }
        painter.text(
            pos2(x, rect.bottom() - 4.0),
            Align2::CENTER_BOTTOM,
            label,
            font.clone(),
            text,
        );
    }
    painter.text(
        pos2(rect.right() - 4.0, rect.top() + 2.0),
        Align2::RIGHT_TOP,
        "Hz",
        font.clone(),
        text,
    );

    // Curves: one point per device-independent pixel, cached between frames.
    let steps = (w.max(200.0) as usize).clamp(400, 4000);
    curves.refresh(bands, sample_rate, steps);
    let frac = 1.0 / (steps.saturating_sub(1)).max(1) as f32;
    for (i, band) in bands.iter().enumerate() {
        if !band.enabled {
            continue;
        }
        let color = band_color(i);
        let points: Vec<Pos2> = curves.per_band[i]
            .iter()
            .enumerate()
            .map(|(s, &db)| pos2(rect.left() + s as f32 * frac * w, rect.top() + y_of(db, h)))
            .collect();
        painter.line(points, egui::epaint::PathStroke::new(1.6, color));
    }

    // Combined response.
    let combined: Vec<Pos2> = curves
        .combined
        .iter()
        .enumerate()
        .map(|(s, &db)| pos2(rect.left() + s as f32 * frac * w, rect.top() + y_of(db, h)))
        .collect();
    painter.line(
        combined,
        egui::epaint::PathStroke::new(2.4, Color32::from_gray(235)),
    );

    // Probe tone marker.
    if let Some(pf) = probe_freq {
        if pf > 0.0 && pf <= fhi {
            let x = rect.left() + x_of(pf, w, sample_rate);
            painter.vline(
                x,
                Rangef::new(rect.top(), rect.bottom()),
                Stroke::new(1.0, Color32::from_rgb(250, 90, 120)),
            );
            painter.text(
                pos2(x + 3.0, rect.top() + 2.0),
                Align2::LEFT_TOP,
                "probe",
                font.clone(),
                Color32::from_rgb(250, 90, 120),
            );
        }
    }

    // Handles.
    for (i, band) in bands.iter().enumerate() {
        if !band.enabled {
            continue;
        }
        let c = pos2(
            rect.left() + x_of(band.freq, w, sample_rate),
            rect.top() + y_of(band.handle_db(), h),
        );
        let r = if i == selected { 7.0 } else { 5.0 };
        painter.circle_filled(c, r + 1.5, Color32::from_black_alpha(140));
        painter.circle_filled(c, r, band_color(i));
    }

    // Dragging.
    if response.drag_started() {
        let p = response.interact_pointer_pos().unwrap_or(Pos2::NAN);
        *drag = nearest(bands, p, rect, w, h, sample_rate, 18.0);
    }
    if response.dragged()
        && let Some(i) = *drag
    {
        let p = response.interact_pointer_pos().unwrap_or(Pos2::NAN);
        if p.is_finite() {
            let f = freq_of_x(p.x - rect.left(), w, sample_rate);
            let db = db_of_y(p.y - rect.top(), h);
            let gain = if bands[i].kind.uses_gain() {
                db.clamp(-48.0, 48.0)
            } else {
                bands[i].gain_db
            };
            on_change(i, (f * 100.0).round() / 100.0, gain);
        }
    }
    if response.drag_stopped() {
        *drag = None;
    }
    if response.clicked() {
        let p = response.interact_pointer_pos().unwrap_or(Pos2::NAN);
        if let Some(i) = nearest(bands, p, rect, w, h, sample_rate, 26.0) {
            on_select(i);
        }
    }

    let _ = &text;
    if response.hovered() {
        let p = response.hover_pos().unwrap_or(Pos2::NAN);
        if p.is_finite() {
            let f = freq_of_x(p.x - rect.left(), w, sample_rate);
            let db = curves.response_at(bands, f, sample_rate);
            response
                .clone()
                .on_hover_text(format!("{}   {:+.2} dB", fmt_freq(f), db));
        }
    }
    response
}

/// Handle closest to `p` (in pixels), if within `tol`.
fn nearest(
    bands: &[Band; N_BANDS],
    p: Pos2,
    rect: Rect,
    w: f32,
    h: f32,
    sample_rate: f64,
    tol: f32,
) -> Option<usize> {
    if !p.is_finite() {
        return None;
    }
    let mut best: Option<(f32, usize)> = None;
    for (i, band) in bands.iter().enumerate() {
        if !band.enabled {
            continue;
        }
        let c = pos2(
            rect.left() + x_of(band.freq, w, sample_rate),
            rect.top() + y_of(band.handle_db(), h),
        );
        let d = (p - c).length();
        if d <= tol && best.map(|(bd, _)| d < bd).unwrap_or(true) {
            best = Some((d, i));
        }
    }
    best.map(|(_, i)| i)
}

/// Small horizontal level bar used by the meters.
pub fn level_bar(ui: &mut Ui, width: f32, height: f32, peak: f64, rms: f64) {
    let (resp, painter) = ui.allocate_painter(vec2(width, height), Sense::hover());
    let r = resp.rect;
    painter.rect_filled(r, 0.0, Color32::from_rgb(18, 20, 24));
    let to_x = |db: f64| -> f32 {
        let t = ((db.max(-60.0) + 60.0) / 60.0).clamp(0.0, 1.0);
        r.left() + t as f32 * r.width()
    };
    let peak_x = to_x(20.0 * (peak.max(1e-9)).log10());
    let rms_x = to_x(20.0 * (rms.max(1e-9)).log10());
    painter.rect_filled(
        Rect::from_min_max(pos2(r.left(), r.top() + 1.0), pos2(rms_x, r.bottom() - 1.0)),
        0.0,
        Color32::from_rgb(70, 160, 90),
    );
    painter.rect_filled(
        Rect::from_min_max(pos2(rms_x, r.top() + 1.0), pos2(peak_x, r.bottom() - 1.0)),
        0.0,
        Color32::from_rgb(220, 190, 80),
    );
    for db in [-48.0, -36.0, -24.0, -12.0, 0.0] {
        painter.vline(
            to_x(db),
            Rangef::new(r.top(), r.bottom()),
            Stroke::new(1.0, Color32::from_gray(70)),
        );
    }
}
