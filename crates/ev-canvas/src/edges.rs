//! Paths as lines in the pixels of a target.
//!
//! A path is transformed, its curves are cut into lines that stay within
//! [`TOLERANCE`] of them, and each line that can change a pixel of the
//! target is kept. The GPU adds up, per pixel, the area right of each
//! line (`shaders/canvas.metal`), so a line matters only when a pixel of
//! the target lies in its rows and is not left of it: lines above, below
//! or right of the target are dropped, lines left of it stay.
//!
//! Each line carries the right bound of its contour. A closed contour
//! winds zero times around every point right of it, so its lines add
//! nothing there and their quads stop at that bound.

use usvg::tiny_skia_path::{Path, PathSegment, Point, Transform};

/// The most a line may stray from its curve, in pixels.
const TOLERANCE: f32 = 0.2;

/// The most lines one curve becomes: a curve this long is mostly outside
/// any target.
const MAX_LINES: f32 = 256.0;

/// `Line` in `canvas.metal`.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) struct Line {
    /// x0, y0, x1, y1 in pixels, in the direction the path drew it.
    pub p: [f32; 4],
    /// The right bound of the line's contour, in whole pixels.
    pub right: f32,
}

const _: () = assert!(size_of::<Line>() == 20);

/// Appends the lines of `path` under `ts` that can change a pixel of a
/// `width` by `height` target.
pub(crate) fn flatten(
    path: &Path,
    ts: Transform,
    (width, height): (f32, f32),
    out: &mut Vec<Line>,
) {
    let mut f = Flattener {
        out,
        width,
        height,
        start: 0,
        right: f32::MIN,
    };
    f.start = f.out.len();
    let map = |mut p: Point| {
        ts.map_point(&mut p);
        p
    };
    let (mut first, mut last) = (Point::zero(), Point::zero());
    for segment in path.segments() {
        match segment {
            PathSegment::MoveTo(p) => {
                // a fill closes every contour, closed or not
                f.line(last, first);
                f.end_contour();
                first = map(p);
                last = first;
            }
            PathSegment::LineTo(p) => {
                let p = map(p);
                f.line(last, p);
                last = p;
            }
            PathSegment::QuadTo(p1, p2) => {
                let (p1, p2) = (map(p1), map(p2));
                f.quad(last, p1, p2);
                last = p2;
            }
            PathSegment::CubicTo(p1, p2, p3) => {
                let (p1, p2, p3) = (map(p1), map(p2), map(p3));
                f.cubic(last, p1, p2, p3);
                last = p3;
            }
            PathSegment::Close => {
                f.line(last, first);
                last = first;
            }
        }
    }
    f.line(last, first);
    f.end_contour();
}

struct Flattener<'a> {
    out: &'a mut Vec<Line>,
    width: f32,
    height: f32,
    /// Where the open contour's lines start in `out`.
    start: usize,
    /// The largest x of the open contour.
    right: f32,
}

impl Flattener<'_> {
    fn line(&mut self, a: Point, b: Point) {
        self.right = self.right.max(a.x).max(b.x);
        // a line along a row covers no area, and only an exact one is
        // dropped; one with a coordinate that is not a number (a
        // transform that overflowed) would poison every sum it touches
        #[allow(clippy::float_cmp)]
        let spans_rows = a.y != b.y && a.y.max(b.y) > 0.0 && a.y.min(b.y) < self.height;
        let finite = (a.x + a.y + b.x + b.y).is_finite();
        if finite && spans_rows && a.x.min(b.x) < self.width {
            self.out.push(Line {
                p: [a.x, a.y, b.x, b.y],
                right: 0.0,
            });
        }
    }

    fn end_contour(&mut self) {
        let right = self.right.ceil().min(self.width);
        for line in &mut self.out[self.start..] {
            line.right = right;
        }
        self.start = self.out.len();
        self.right = f32::MIN;
    }

    /// True when a curve inside the box of `points` changes no pixel, or
    /// changes them as its chord does: it is above, below or right of the
    /// target (nothing), or left of it (only its rows matter).
    fn as_chord(&mut self, points: &[Point]) -> bool {
        let (mut l, mut t, mut r, mut b) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for p in points {
            l = l.min(p.x);
            r = r.max(p.x);
            t = t.min(p.y);
            b = b.max(p.y);
        }
        // the control points bound the curve: a larger right bound only
        // makes the contour's quads wider than they need to be
        self.right = self.right.max(r);
        b <= 0.0 || t >= self.height || l >= self.width || r <= 0.0
    }

    fn quad(&mut self, p0: Point, p1: Point, p2: Point) {
        if self.as_chord(&[p0, p1, p2]) {
            return self.line(p0, p2);
        }
        // Wang's bound on the lines a quadratic needs
        let bend = second_difference(p0, p1, p2);
        let lines = count(bend / (4.0 * TOLERANCE));
        self.curve(p0, p2, lines, |t| {
            let s = 1.0 - t;
            mix(&[p0, p1, p2], &[s * s, 2.0 * s * t, t * t])
        });
    }

    fn cubic(&mut self, p0: Point, p1: Point, p2: Point, p3: Point) {
        if self.as_chord(&[p0, p1, p2, p3]) {
            return self.line(p0, p3);
        }
        // Wang's bound on the lines a cubic needs
        let bend = second_difference(p0, p1, p2).max(second_difference(p1, p2, p3));
        let lines = count(3.0 * bend / (4.0 * TOLERANCE));
        self.curve(p0, p3, lines, |t| {
            let s = 1.0 - t;
            let weights = [s * s * s, 3.0 * s * s * t, 3.0 * s * t * t, t * t * t];
            mix(&[p0, p1, p2, p3], &weights)
        });
    }

    /// A curve from `from` to `to` as `lines` lines, `at` giving its
    /// point for a parameter between 0 and 1.
    fn curve(&mut self, from: Point, to: Point, lines: u32, at: impl Fn(f32) -> Point) {
        let mut last = from;
        for i in 1..lines {
            #[allow(clippy::cast_precision_loss)] // at most MAX_LINES
            let next = at(i as f32 / lines as f32);
            self.line(last, next);
            last = next;
        }
        self.line(last, to);
    }
}

/// The length of `a - 2b + c`: how far a curve bends between three of its
/// control points.
fn second_difference(a: Point, b: Point, c: Point) -> f32 {
    (a.x - 2.0 * b.x + c.x).hypot(a.y - 2.0 * b.y + c.y)
}

/// The sum of `points`, each times its weight.
fn mix(points: &[Point], weights: &[f32]) -> Point {
    let mut sum = Point::zero();
    for (p, w) in points.iter().zip(weights) {
        sum.x += p.x * w;
        sum.y += p.y * w;
    }
    sum
}

/// The lines for a curve whose bound is `squared`: its square root,
/// between one and [`MAX_LINES`].
fn count(squared: f32) -> u32 {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // clamped
    let n = squared.sqrt().ceil().clamp(1.0, MAX_LINES) as u32;
    n
}

#[cfg(test)]
mod tests {
    use usvg::tiny_skia_path::PathBuilder;

    use super::*;

    fn lines(path: &Path, ts: Transform) -> Vec<Line> {
        let mut out = Vec::new();
        flatten(path, ts, (100.0, 100.0), &mut out);
        out
    }

    #[test]
    fn a_rect_keeps_its_two_sides_and_its_right_bound() {
        let mut b = PathBuilder::new();
        b.move_to(10.0, 10.0);
        b.line_to(30.5, 10.0);
        b.line_to(30.5, 20.0);
        b.line_to(10.0, 20.0);
        b.close();
        let got = lines(&b.finish().unwrap(), Transform::identity());
        // the horizontal lines cover no area
        assert_eq!(
            got,
            [
                Line {
                    p: [30.5, 10.0, 30.5, 20.0],
                    right: 31.0
                },
                Line {
                    p: [10.0, 20.0, 10.0, 10.0],
                    right: 31.0
                },
            ]
        );
    }

    #[test]
    fn lines_that_change_no_pixel_are_dropped() {
        let rect = |x: f32, y: f32| {
            let mut b = PathBuilder::new();
            b.move_to(x, y);
            b.line_to(x + 10.0, y);
            b.line_to(x + 10.0, y + 10.0);
            b.line_to(x, y + 10.0);
            b.close();
            b.finish().unwrap()
        };
        let id = Transform::identity();
        assert!(lines(&rect(20.0, -30.0), id).is_empty(), "above");
        assert!(lines(&rect(20.0, 120.0), id).is_empty(), "below");
        assert!(lines(&rect(120.0, 20.0), id).is_empty(), "right");
        // left of the target, its rows still count
        assert_eq!(lines(&rect(-30.0, 20.0), id).len(), 2);
        // an open contour is closed
        let mut b = PathBuilder::new();
        b.move_to(10.0, 10.0);
        b.line_to(20.0, 30.0);
        b.line_to(5.0, 30.0);
        assert_eq!(lines(&b.finish().unwrap(), id).len(), 2);
    }

    #[test]
    fn a_curve_stays_within_the_tolerance() {
        let mut b = PathBuilder::new();
        b.push_circle(50.0, 50.0, 40.0);
        let got = lines(&b.finish().unwrap(), Transform::identity());
        assert!(got.len() < 80, "{} lines", got.len());
        for line in &got {
            let [x0, y0, x1, y1] = line.p;
            let mid = (f32::midpoint(x0, x1) - 50.0).hypot(f32::midpoint(y0, y1) - 50.0);
            assert!((mid - 40.0).abs() <= TOLERANCE, "{mid}");
            assert_eq!(line.right, 90.0);
        }
        // a curve left of the target is its chord: one line for each of
        // the circle's curves
        let far = lines(
            &{
                let mut b = PathBuilder::new();
                b.push_circle(-50.0, 50.0, 40.0);
                b.finish().unwrap()
            },
            Transform::identity(),
        );
        assert!(
            far.len() <= 16 && far.len() < got.len(),
            "{} lines",
            far.len()
        );
    }
}
