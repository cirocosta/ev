//! What one target shows: filled and stroked paths, as the lines and
//! boxes the GPU draws. Building a scene is plain CPU work for a worker
//! thread; a [`crate::Renderer`] draws it.

use usvg::tiny_skia_path::{Path, PathStroker, Rect, Stroke, Transform};

use crate::edges::{self, Line};

/// A color with straight alpha, each part from 0 to 1.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Color {
    pub const TRANSPARENT: Self = Self::rgba(0.0, 0.0, 0.0, 0.0);

    pub const fn rgba(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }

    pub fn rgba8(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self::rgba(
            f32::from(r) / 255.0,
            f32::from(g) / 255.0,
            f32::from(b) / 255.0,
            f32::from(a) / 255.0,
        )
    }

    fn premultiplied(self, opacity: f32) -> [f32; 4] {
        let a = (self.a * opacity).clamp(0.0, 1.0);
        [self.r * a, self.g * a, self.b * a, a]
    }
}

/// Which points of a path are inside it.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum FillRule {
    /// Those the path winds around a number of times that is not zero.
    #[default]
    NonZero,
    /// Those it winds around an odd number of times.
    EvenOdd,
}

/// `Fill` in `canvas.metal`: the box of a path and how to shade it.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) struct Fill {
    /// l, t, r, b in whole pixels.
    pub bounds: [f32; 4],
    /// Premultiplied.
    pub color: [f32; 4],
    pub even_odd: u32,
    pub pad: u32,
}

const _: () = assert!(size_of::<Fill>() == 40);

/// Paths drawn together: their lines in one draw, then their boxes in
/// another. Their boxes do not meet, so the order among them is free and
/// their sums do not mix.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Batch {
    pub lines: u32,
    pub fills: u32,
}

/// The most paths in a batch.
const MAX_BATCH: usize = 64;

/// The paths of one target of `width` by `height` pixels.
#[derive(Debug)]
pub struct Scene {
    pub(crate) width: u32,
    pub(crate) height: u32,
    /// Premultiplied.
    pub(crate) clear: [f32; 4],
    pub(crate) lines: Vec<Line>,
    pub(crate) fills: Vec<Fill>,
    /// Where each batch ends in `lines` and `fills`.
    pub(crate) batches: Vec<Batch>,
    /// Where the open batch starts in `fills`.
    open: usize,
}

impl Scene {
    /// An empty scene over `background`.
    pub fn new(width: u32, height: u32, background: Color) -> Self {
        Self {
            width,
            height,
            clear: background.premultiplied(1.0),
            lines: Vec::new(),
            fills: Vec::new(),
            batches: Vec::new(),
            open: 0,
        }
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    /// Fills `path` under `ts` with `color` at `opacity`.
    pub(crate) fn fill(
        &mut self,
        path: &Path,
        rule: FillRule,
        color: Color,
        opacity: f32,
        ts: Transform,
    ) {
        let Some(bounds) = self.visible(path.bounds(), 0.0, ts) else {
            return;
        };
        let first = self.lines.len();
        edges::flatten(path, ts, self.size(), &mut self.lines);
        if self.lines.len() == first {
            return;
        }
        // a batch is searched for every path added to it: bounded, so
        // that a scene of thousands of paths that never meet stays linear
        let open = &self.fills[self.open..];
        if open.len() == MAX_BATCH || open.iter().any(|f| meet(f.bounds, bounds)) {
            self.close_batch(first);
        }
        self.fills.push(Fill {
            bounds,
            color: color.premultiplied(opacity),
            even_odd: u32::from(rule == FillRule::EvenOdd),
            pad: 0,
        });
    }

    /// Strokes `path` under `ts` with `color` at `opacity`.
    pub(crate) fn stroke(
        &mut self,
        path: &Path,
        stroke: &Stroke,
        color: Color,
        opacity: f32,
        ts: Transform,
    ) {
        let scale = PathStroker::compute_resolution_scale(&ts);
        // a line thinner than a pixel is drawn a pixel wide and fainter,
        // so that it does not break up
        let thin = (stroke.width * scale).min(1.0);
        let width = stroke.width / thin;
        // how far the outline can be from the path: half the width, times
        // the miter limit at a sharp join or the diagonal of a square cap
        let reach = width * 0.5 * stroke.miter_limit.max(std::f32::consts::SQRT_2);
        if self.visible(path.bounds(), reach, ts).is_none() {
            return;
        }
        let stroke = Stroke {
            width,
            ..stroke.clone()
        };
        let opacity = opacity * thin;
        let dashed;
        let mut source = path;
        if let Some(dash) = &stroke.dash {
            let Some(path) = path.dash(dash, scale) else {
                return;
            };
            dashed = path;
            source = &dashed;
        }
        if let Some(outline) = source.stroke(&stroke, scale) {
            self.fill(&outline, FillRule::NonZero, color, opacity, ts);
        }
    }

    fn size(&self) -> (f32, f32) {
        #[allow(clippy::cast_precision_loss)] // a texture's sides
        let size = (self.width as f32, self.height as f32);
        size
    }

    /// The whole pixels of the target that `bounds`, grown by `reach` and
    /// put under `ts`, touches; `None` when it touches none.
    fn visible(&self, bounds: Rect, reach: f32, ts: Transform) -> Option<[f32; 4]> {
        let grown = Rect::from_ltrb(
            bounds.left() - reach,
            bounds.top() - reach,
            bounds.right() + reach,
            bounds.bottom() + reach,
        )?;
        let b = grown.transform(ts)?;
        let (width, height) = self.size();
        let (l, t) = (b.left().floor().max(0.0), b.top().floor().max(0.0));
        let (r, b) = (b.right().ceil().min(width), b.bottom().ceil().min(height));
        (l < r && t < b).then_some([l, t, r, b])
    }

    /// Ends the open batch before the lines from `lines` on: the path
    /// being added starts the next one.
    fn close_batch(&mut self, lines: usize) {
        #[allow(clippy::cast_possible_truncation)] // far below 2^32 lines
        self.batches.push(Batch {
            lines: lines as u32,
            fills: self.fills.len() as u32,
        });
        self.open = self.fills.len();
    }

    /// Every batch, the open one included, as where it ends.
    pub(crate) fn batches(&self) -> impl Iterator<Item = Batch> + '_ {
        #[allow(clippy::cast_possible_truncation)] // far below 2^32 lines
        let last = Batch {
            lines: self.lines.len() as u32,
            fills: self.fills.len() as u32,
        };
        self.batches
            .iter()
            .copied()
            .chain((self.open < self.fills.len()).then_some(last))
    }
}

fn meet(a: [f32; 4], b: [f32; 4]) -> bool {
    a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3]
}

#[cfg(test)]
mod tests {
    use usvg::tiny_skia_path::PathBuilder;

    use super::*;

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Path {
        PathBuilder::from_rect(Rect::from_xywh(x, y, w, h).unwrap())
    }

    const RED: Color = Color::rgba(1.0, 0.0, 0.0, 1.0);

    fn fill(scene: &mut Scene, path: &Path) {
        scene.fill(path, FillRule::NonZero, RED, 1.0, Transform::identity());
    }

    #[test]
    fn paths_that_do_not_meet_share_a_batch() {
        let mut scene = Scene::new(100, 100, Color::TRANSPARENT);
        fill(&mut scene, &rect(0.0, 0.0, 10.0, 10.0));
        fill(&mut scene, &rect(20.0, 0.0, 10.0, 10.0));
        // over the first: a new batch, so that it is shaded after
        fill(&mut scene, &rect(5.0, 5.0, 10.0, 10.0));
        fill(&mut scene, &rect(40.0, 40.0, 10.0, 10.0));
        let batches: Vec<_> = scene.batches().collect();
        assert_eq!(
            batches,
            [Batch { lines: 4, fills: 2 }, Batch { lines: 8, fills: 4 }]
        );
    }

    #[test]
    fn a_path_outside_the_target_is_not_recorded() {
        let mut scene = Scene::new(100, 100, Color::TRANSPARENT);
        fill(&mut scene, &rect(200.0, 0.0, 10.0, 10.0));
        fill(&mut scene, &rect(0.0, -50.0, 10.0, 10.0));
        let far = PathBuilder::from_rect(Rect::from_xywh(300.0, 10.0, 10.0, 10.0).unwrap());
        scene.stroke(&far, &Stroke::default(), RED, 1.0, Transform::identity());
        assert_eq!(scene.batches().count(), 0);
        assert_eq!(scene.lines.len(), 0);
        // partly inside: its box is cut to the target
        fill(&mut scene, &rect(90.5, 90.5, 30.0, 30.0));
        assert_eq!(scene.fills[0].bounds, [90.0, 90.0, 100.0, 100.0]);
    }

    #[test]
    fn a_thin_stroke_is_a_pixel_wide_and_fainter() {
        let mut scene = Scene::new(100, 100, Color::TRANSPARENT);
        let mut b = PathBuilder::new();
        b.move_to(10.0, 50.0);
        b.line_to(90.0, 50.0);
        let stroke = Stroke {
            width: 0.25,
            ..Stroke::default()
        };
        scene.stroke(
            &b.finish().unwrap(),
            &stroke,
            RED,
            1.0,
            Transform::identity(),
        );
        assert_eq!(scene.fills[0].bounds, [10.0, 49.0, 90.0, 51.0]);
        assert_eq!(scene.fills[0].color, [0.25, 0.0, 0.0, 0.25]);
    }
}
