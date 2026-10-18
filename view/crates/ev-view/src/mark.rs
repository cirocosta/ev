//! A mark that calls for attention: a fine hatched underline under the
//! words it is about, light diagonal strokes for something pending and a
//! cross-hatch for something settled. Review comments use it under the
//! text they are on; the same vocabulary suits other marks later, such as
//! pending approvals or words the model is unsure of.

use gpui::{
    AnyElement, Bounds, IntoElement, ParentElement, PathBuilder, Pixels, Rgba, Styled, canvas, div,
    point, px,
};

/// How strong a mark is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    /// Pending, such as a draft comment: diagonal strokes, ////.
    Light,
    /// Settled, such as a sent comment: a cross-hatch, xxxx.
    Strong,
}

/// The height of the hatched band and the gap between strokes.
const BAND: f32 = 3.;
const STEP: f32 = 3.;

/// `body` with a hatched band under it, in `color`. Only marked text
/// pays for the strokes, which are painted, not laid out.
pub fn underline(body: impl IntoElement, mark: Mark, color: Rgba) -> AnyElement {
    div()
        .relative()
        .pb(px(BAND + 2.))
        .child(body)
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, (), window, _| paint(bounds, mark, color, window),
            )
            .absolute()
            .left_0()
            .right_0()
            .bottom_0()
            .h(px(BAND)),
        )
        .into_any_element()
}

fn paint(bounds: Bounds<Pixels>, mark: Mark, color: Rgba, window: &mut gpui::Window) {
    let (left, right) = (bounds.origin.x, bounds.origin.x + bounds.size.width);
    let (top, bottom) = (bounds.origin.y, bounds.origin.y + bounds.size.height);
    let mut path = PathBuilder::stroke(px(1.));
    let mut x = left;
    while x + px(BAND) <= right {
        path.move_to(point(x, bottom));
        path.line_to(point(x + px(BAND), top));
        if mark == Mark::Strong {
            path.move_to(point(x, top));
            path.line_to(point(x + px(BAND), bottom));
        }
        x += px(STEP);
    }
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}
