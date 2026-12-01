//! Layout guard rails for the narrow window.
//!
//! The window is laid out head-lessly here: `Context::run_ui` runs one pass with a
//! given screen rectangle, and the resulting shapes are checked against the clip
//! rectangles they were painted with.  Shapes outside their clip are not rendered,
//! so a widget that ends up outside its panel is simply missing on screen — which
//! is exactly the failure these tests look for.

use egui::{Context, RawInput, Rect, Vec2};
use notchedmusic::gui::{App, MIN_WINDOW, Settings, filters_narrow, filters_per_row};
use notchedmusic::player::Output;

#[test]
#[allow(clippy::assertions_on_constants)]
fn minimum_window_size_is_stated() {
    assert!(
        MIN_WINDOW == [520.0, 400.0],
        "520 × 400 is written into README and docs/USAGE.md"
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
    let mut app = App::new(
        vec![],
        None,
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
    // Anything wider than the window is clipped and simply gone.  Vertical
    // overflow is fine (the filter row scrolls), horizontal overflow is not: no
    // scroll area scrolls sideways here.
    for (w, h) in [
        (520.0f32, 400.0f32),
        (700.0, 500.0),
        (900.0, 620.0),
        (1400.0, 900.0),
    ] {
        let (shapes, screen) = shapes(w, h);
        let mut over = 0.0_f32;
        let mut worst = String::new();
        for shape in &shapes {
            if matches!(shape, egui::Shape::Noop | egui::Shape::Vec(_)) {
                continue;
            }
            let r = shape.visual_bounding_rect();
            let right = (r.max.x - screen.max.x).max(0.0);
            let left = (screen.min.x - r.min.x).max(0.0);
            if right.max(left) > over {
                over = right.max(left);
                worst = describe(shape);
            }
        }
        assert!(
            over <= 2.0,
            "{w} × {h}: {} px past the window edge, worst shape {worst}",
            over
        );
    }
}

/// Short, stable description of an offending shape.
fn describe(shape: &egui::Shape) -> String {
    match shape {
        egui::Shape::Text(t) => format!("text {:?}", t.galley.text()),
        other => format!("{:?}", std::mem::discriminant(other)),
    }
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
