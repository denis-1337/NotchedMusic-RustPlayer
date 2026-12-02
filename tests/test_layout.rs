//! Layout guard rails for the narrow window.
//!
//! The window is built from the compiled factory preset, so the run does not
//! depend on a `~/.config/notchedmusic` directory — the widest state (six shape
//! names such as "High shelf") is what gets measured.
//!
//! The window is laid out head-lessly here: `Context::run_ui` runs one pass with a
//! given screen rectangle, and the resulting shapes are checked against the clip
//! rectangles they were painted with.  Shapes outside their clip are not rendered,
//! so a widget that ends up outside its panel is simply missing on screen — which
//! is exactly the failure these tests look for.

use egui::{Context, RawInput, Rect, Vec2};
use notchedmusic::gui::{
    App, MIN_WINDOW, Settings, filter_columns, filters_narrow, filters_per_row,
};
use notchedmusic::player::Output;

#[test]
#[allow(clippy::assertions_on_constants)]
fn minimum_window_size_is_stated() {
    assert!(
        MIN_WINDOW == [470.0, 330.0],
        "470 × 330 is written into README and docs/USAGE.md"
    );
}

#[test]
fn the_filter_row_switches_to_drag_values_when_narrow() {
    assert!(
        !filters_narrow(1200.0, true),
        "wide window keeps the sliders"
    );
    assert!(
        !filters_narrow(700.0, true),
        "700 px still has room for sliders"
    );
    assert!(filters_narrow(540.0, true), "540 px does not");
    assert!(
        filters_narrow(4000.0, false),
        "and the setting switches the sliders off regardless"
    );
    // Six panels need a row each to be of any use; a row of six 200 px panels is
    // fine, three 350 px panels are fine, two 300 px panels are not.
    assert_eq!(filters_per_row(1384.0, true), 6, "one row of six");
    assert_eq!(filters_per_row(1200.0, true), 3, "three columns");
    assert_eq!(filters_per_row(700.0, true), 3, "still three at 700 px");
    assert_eq!(filters_per_row(540.0, true), 2, "compact below that");
    assert_eq!(filters_per_row(1384.0, false), 2, "sliders off = compact");
}

#[test]
fn a_short_window_gets_one_row_of_six_panels() {
    // The target machine is small: two rows of panels would push the curve away.
    assert_eq!(
        filter_columns(1024.0, 400.0, true),
        6,
        "short window: all six in one row"
    );
    assert_eq!(
        filter_columns(1024.0, 700.0, true),
        6,
        "700 px are not enough for two rows of panels and a readable curve"
    );
    assert_eq!(
        filter_columns(1024.0, 900.0, true),
        3,
        "tall enough for two rows of three"
    );
    assert_eq!(
        filter_columns(1384.0, 700.0, true),
        6,
        "and wide enough for one row of six"
    );
    assert_eq!(filter_columns(300.0, 300.0, true), 2, "too thin for that");
}

#[test]
fn settings_written_by_an_older_version_still_load() {
    // The fields added for the narrow layout must not invalidate an existing
    // settings.json — loading would silently fall back to the defaults.
    let s: Settings = serde_json::from_str(r#"{"rate":44100,"volume":0.5}"#).unwrap();
    assert_eq!(s.rate, 44100);
    assert!(s.show_playlist, "the playlist is on unless switched off");
    assert!(s.sliders, "the sliders are on unless switched off");
}

#[test]
fn settings_survive_a_round_trip() {
    let a = Settings {
        show_playlist: false,
        sliders: false,
        window: [640.0, 480.0],
        ..Settings::default()
    };
    let b: Settings = serde_json::from_str(&serde_json::to_string(&a).unwrap()).unwrap();
    assert_eq!(b.show_playlist, a.show_playlist);
    assert_eq!(b.sliders, a.sliders);
    assert_eq!(b.window, a.window);
}

/// One head-less layout pass, returned as painted shapes.
fn shapes(w: f32, h: f32) -> (Vec<egui::Shape>, Rect) {
    let screen = Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(w, h));
    let ctx = Context::default();
    // The factory preset by name, not `None`: with `None` the app takes
    // whatever the machine's config folder holds, and someone with a saved
    // preset then measures a different window than CI does.  The compiled
    // factory preset is the same everywhere, and it is the widest state there
    // is because its six bands carry real frequencies.
    let mut app = App::new(
        vec![],
        Some("Notched Music".to_string()),
        Output {
            device_id: None,
            rate: 48_000,
            silent: true,
            buffer_ms: 0,
        },
        true,
        None,
    );
    let mut out = ctx.run_ui(
        RawInput {
            screen_rect: Some(screen),
            time: Some(0.1),
            ..Default::default()
        },
        |ui| app.paint(ui),
    );
    // The pass asks for its fonts as textures; dropping that delta unapplied
    // panics, and nothing here renders the picture.
    out.textures_delta.clear();
    let shapes = out.shapes.into_iter().map(|c| c.shape).collect::<Vec<_>>();
    (shapes, screen)
}

#[test]
fn nothing_is_laid_out_past_the_side_of_the_window() {
    // Vertical overflow is fine (the filter area scrolls), horizontal overflow is
    // not: no scroll area here scrolls sideways.  What has to stay inside is what
    // the user reads and clicks — text, and every widget drawn with a border
    // (buttons, sliders, plots, separators).  A plain container *background* is
    // exempt: egui paints it over the whole extent of the container's content, and
    // a scroll area that does not shrink horizontally becomes as wide as its
    // widest row, so such a background can run a few pixels past the window edge —
    // where egui clips it away and nothing inside it is lost.  Measured at
    // 520 × 400 in the widest state (the compiled factory preset, whose panels
    // carry the long shape names): 0.0 px of text, 0.5 px of separator stroke,
    // 9.2 px of background.  A background is still not allowed to eat a quarter of
    // the window.
    for (w, h) in [
        (520.0f32, 400.0f32),
        (700.0, 500.0),
        (900.0, 620.0),
        (1400.0, 900.0),
    ] {
        let (shapes, screen) = shapes(w, h);
        let mut content = 0.0_f32;
        let mut background = 0.0_f32;
        let mut worst_content = String::new();
        let mut worst_background = String::new();
        for shape in &shapes {
            if matches!(shape, egui::Shape::Noop | egui::Shape::Vec(_)) {
                continue;
            }
            let r = shape.visual_bounding_rect();
            let bleed = (r.max.x - screen.max.x).max(screen.min.x - r.min.x);
            let is_background = match shape {
                egui::Shape::Text(_) | egui::Shape::LineSegment { .. } => false,
                egui::Shape::Rect(s) => s.stroke.width == 0.0,
                egui::Shape::Path(p) => p.stroke.width == 0.0,
                egui::Shape::Circle(c) => c.stroke.width == 0.0,
                egui::Shape::Mesh(_) => true,
                _ => false,
            };
            let (best, label) = if is_background {
                (&mut background, &mut worst_background)
            } else {
                (&mut content, &mut worst_content)
            };
            if bleed > *best {
                *best = bleed;
                *label = describe(shape, r);
            }
        }
        assert!(
            content <= 0.6,
            "{w} × {h}: {} px of content past the window edge, worst {worst_content}",
            content
        );
        assert!(
            background <= 24.0,
            "{w} × {h}: {} px of background past the window edge, worst {worst_background}",
            background
        );
    }
}

/// Short, stable description of an offending shape, with the rectangle that
/// stuck out so a failure can be traced without re-running the layout by hand.
fn describe(shape: &egui::Shape, rect: Rect) -> String {
    let what = match shape {
        egui::Shape::Text(t) => format!("text {:?}", t.galley.text()),
        other => format!("{:?}", std::mem::discriminant(other)),
    };
    format!("{what} in [{:.1} .. {:.1}]", rect.min.x, rect.max.x)
}

#[test]
fn transport_and_status_keep_their_second_row() {
    // Both are panels, and a panel in egui does not grow with its content: the
    // app has to give them the height of two rows when it splits them.  Without
    // it the volume control and the level meter are clipped away at any size.
    for (w, h) in [(520.0f32, 400.0f32), (700.0, 500.0)] {
        let (shapes, screen) = shapes(w, h);
        let mut found = vec![];
        for shape in &shapes {
            if let egui::Shape::Text(t) = shape {
                let text = t.galley.text().to_string();
                if (text.contains("dB") || text.contains("buffer"))
                    && shape.visual_bounding_rect().max.y <= screen.max.y
                {
                    found.push(text);
                }
            }
        }
        assert!(
            found.iter().any(|t| t.contains("dB")),
            "{w} × {h}: the volume readout is not visible"
        );
        assert!(
            found.iter().any(|t| t.contains("buffer")),
            "{w} × {h}: the status line is not visible"
        );
    }
}
