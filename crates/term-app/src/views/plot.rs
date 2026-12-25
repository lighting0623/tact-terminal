//! Lines of how something went over time.

use gpui::{Bounds, Hsla, IntoElement, PathBuilder, Pixels, Styled, Window, canvas, point, px};

/// A place in a plot: how far from its left and from its lower edge, both from 0 to 1.
pub type Place = (f32, f32);

/// A line through `places`, `width` thick, over a wash of its colour. It fills the room it is
/// given. Where two places are further apart than `gap`, nothing was measured in between, so the
/// line is interrupted.
pub fn plot(places: Vec<Place>, gap: f32, color: Hsla, width: f32) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            for run in places.chunk_by(|a, b| b.0 - a.0 <= gap) {
                paint_run(run, bounds, color, width, window);
            }
        },
    )
    .size_full()
}

/// How far below the upper edge of a plot of this `height` a value is drawn.
pub fn depth_of(value: f32, height: f32) -> f32 {
    1.0 + (1.0 - value.clamp(0.0, 1.0)) * (height - 2.0)
}

fn paint_run(run: &[Place], bounds: Bounds<Pixels>, color: Hsla, width: f32, window: &mut Window) {
    let height = f32::from(bounds.size.height);
    let places = run.iter().map(|&(x, value)| {
        let left = f32::from(bounds.size.width) * x.clamp(0.0, 1.0);
        bounds.origin + point(px(left), px(depth_of(value, height)))
    });
    let places = places.collect::<Vec<_>>();
    let [first, .., last] = places[..] else {
        return;
    };
    let mut wash = PathBuilder::fill();
    wash.move_to(point(first.x, bounds.bottom()));
    let mut line = PathBuilder::stroke(px(width));
    line.move_to(first);
    for &place in &places {
        wash.line_to(place);
        line.line_to(place);
    }
    wash.line_to(point(last.x, bounds.bottom()));
    wash.close();
    if let Ok(wash) = wash.build() {
        window.paint_path(wash, color.opacity(0.13));
    }
    if let Ok(line) = line.build() {
        window.paint_path(line, color);
    }
}
