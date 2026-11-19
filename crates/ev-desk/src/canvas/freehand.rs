//! Bounded samples of a continuous stroke in source pixels.

use ev_draw::geom::Point;

pub(super) const MAX_SEGMENTS: usize = 8_192;
pub(super) const MIN_STROKE_SEGMENTS: usize = 16;
const MAX_POINTS: usize = 1_024;
const POINT_GAP_SQUARED: f32 = 1.5 * 1.5;

#[derive(Clone)]
pub(super) struct Stroke {
    points: Vec<Point>,
    limit: usize,
}

impl Stroke {
    pub(super) fn new(start: Point, segments: usize) -> Self {
        debug_assert!(segments >= MIN_STROKE_SEGMENTS);
        Self {
            points: vec![start],
            limit: segments.saturating_add(1).min(MAX_POINTS),
        }
    }

    pub(super) fn advance(&mut self, point: Point, finishing: bool) -> bool {
        let last = self.points[self.points.len() - 1];
        let (x, y) = (point.x - last.x, point.y - last.y);
        let distance = x * x + y * y;
        // a release keeps its final endpoint after a real stroke. A tap or
        // microscopic movement on a new stroke still leaves no mark.
        if !distance.is_finite()
            || distance == 0.0
            || (distance < POINT_GAP_SQUARED && !(finishing && self.points.len() > 1))
        {
            return false;
        }
        if self.points.len() == self.limit {
            self.thin();
        }
        self.points.push(point);
        true
    }

    /// Drop one of each three interior samples. Keep the turn that
    /// departs farther from the chord instead of dropping alternating
    /// samples, which can erase the peaks of a dense stroke.
    fn thin(&mut self) {
        let mut kept = 1;
        let mut next = 1;
        while next + 2 < self.points.len() {
            let start = self.points[kept - 1];
            let first = self.points[next];
            let second = self.points[next + 1];
            let end = self.points[next + 2];
            self.points[kept] =
                if chord_distance(first, start, end) >= chord_distance(second, start, end) {
                    first
                } else {
                    second
                };
            self.points[kept + 1] = end;
            kept += 2;
            next += 3;
        }
        self.points.copy_within(next.., kept);
        self.points.truncate(kept + self.points.len() - next);
    }

    pub(super) fn segment_count(&self) -> usize {
        self.points.len() - 1
    }

    pub(super) fn segments(&self) -> impl Iterator<Item = (Point, Point)> + '_ {
        self.points
            .windows(2)
            .filter(|pair| pair[0] != pair[1])
            .map(|pair| (pair[0], pair[1]))
    }
}

/// Squared distance to the segment, including excursions past its ends.
fn chord_distance(point: Point, start: Point, end: Point) -> f32 {
    let dx = end.x - start.x;
    let dy = end.y - start.y;
    let x = point.x - start.x;
    let y = point.y - start.y;
    let chord = dx * dx + dy * dy;
    let t = if chord > 0.0 {
        ((x * dx + y * dy) / chord).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let (x, y) = (x - t * dx, y - t * dy);
    x * x + y * y
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dense_and_overlong_input_keeps_a_continuous_path_and_its_endpoints() {
        for segments in [MIN_STROKE_SEGMENTS, MAX_SEGMENTS] {
            let start = Point::new(0.0, 0.0);
            let mut stroke = Stroke::new(start, segments);
            assert!(!stroke.advance(Point::new(0.5, 0.5), false));
            let mut end = start;
            for i in 1_u16..2_300 {
                end = Point::new(f32::from(i) * 2.0, f32::from(i % 5));
                assert!(stroke.advance(end, false));
                assert!(stroke.segment_count() <= segments.min(MAX_POINTS - 1));
            }
            end.x += 0.5;
            assert!(stroke.advance(end, true));
            let mut edges = stroke.segments();
            let (first, mut previous) = edges.next().unwrap();
            assert_eq!(first, start);
            for (a, b) in edges {
                assert_eq!(a, previous);
                previous = b;
            }
            assert_eq!(previous, end);
        }
    }

    #[test]
    fn thinning_keeps_a_turn_that_alternating_samples_would_drop() {
        let mut stroke = Stroke::new(Point::default(), MIN_STROKE_SEGMENTS);
        let apex = Point::new(2.0, 60.0);
        assert!(stroke.advance(apex, false));
        for x in 2_u16..200 {
            assert!(stroke.advance(Point::new(f32::from(x) * 2.0, 0.0), false));
        }
        assert!(stroke.segments().any(|(_, to)| to == apex));
    }

    #[test]
    fn long_dense_curves_keep_their_shape_through_thinning() {
        let radius = 80.0;
        let mut stroke = Stroke::new(Point::new(radius, 0.0), MAX_SEGMENTS);
        for at in 1_u16..2_300 {
            let (sin, cos) = (f32::from(at) * 0.03).sin_cos();
            assert!(stroke.advance(Point::new(cos * radius, sin * radius), false));
        }
        assert!(stroke.segment_count() < MAX_POINTS);
        assert!(stroke.segments().all(|(from, to)| {
            from.x.midpoint(to.x).hypot(from.y.midpoint(to.y)) >= radius - 5.0
        }));
    }
}
