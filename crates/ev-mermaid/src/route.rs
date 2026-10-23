//! Edges drawn from their routes: smooth curves that leave and reach
//! nodes square to them, markers at their ends, and loops.
//!
//! Ported from Pele's `src/svg/edges.ts` (MIT, see NOTICE), for its
//! default curve.

#![allow(clippy::many_single_char_names, clippy::similar_names)] // geometry reads best short

use std::collections::HashMap;

use crate::layout::compound::RoutePoint;
use crate::layout::layered::ease;
use crate::scene::{Item, Paint, Point, Role, Seg, Stroke, pt};

pub const ARROW: f64 = 8.;
/// How far the handles of a cubic arc reach to draw a quarter circle, by
/// its radius.
pub const KAPPA: f64 = 0.552_284_75;
/// How far the handles of a wide turn reach along its two legs.
const HANDLE: f64 = 0.62;
/// How far an edge runs straight before a marker at its end.
pub const LEAD: f64 = 6.;

/// What an end of an edge draws. Diagrams with other ends (crow's feet,
/// diamonds) add their kinds here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Marker {
    #[default]
    None,
    Arrow,
    Circle,
    Cross,
}

impl Marker {
    /// How much of the line the marker takes.
    pub fn trim(self) -> f64 {
        match self {
            Marker::None => 0.,
            Marker::Arrow => ARROW - 1.,
            Marker::Circle => ARROW,
            Marker::Cross => 4.,
        }
    }

    /// Draws the marker with its tip at `(x, y)`, pointing along
    /// `(dx, dy)`.
    pub fn draw(self, x: f64, y: f64, dx: f64, dy: f64, role: Role) -> Option<Item> {
        let (nx, ny) = (-dy, dx);
        match self {
            Marker::None => None,
            Marker::Arrow => {
                let (bx, by) = (x - dx * ARROW, y - dy * ARROW);
                let half = ARROW * 0.42;
                Some(Item::Path {
                    segs: vec![
                        Seg::Move(pt(x, y)),
                        Seg::Line(pt(bx + nx * half, by + ny * half)),
                        Seg::Line(pt(bx - nx * half, by - ny * half)),
                        Seg::Close,
                    ],
                    fill: Some(Paint::solid(role)),
                    stroke: None,
                })
            }
            Marker::Circle => Some(Item::Path {
                segs: circle(x - dx * 4., y - dy * 4., 3.5),
                fill: Some(Paint::solid(role)),
                stroke: None,
            }),
            Marker::Cross => {
                let (cx, cy) = (x - dx * 4., y - dy * 4.);
                let a = 3.5;
                let (ux, uy) = ((dx + nx) * a, (dy + ny) * a);
                let (vx, vy) = ((dx - nx) * a, (dy - ny) * a);
                Some(Item::Path {
                    segs: vec![
                        Seg::Move(pt(cx - ux, cy - uy)),
                        Seg::Line(pt(cx + ux, cy + uy)),
                        Seg::Move(pt(cx - vx, cy - vy)),
                        Seg::Line(pt(cx + vx, cy + vy)),
                    ],
                    fill: None,
                    stroke: Some(Stroke::solid(role, 1.)),
                })
            }
        }
    }
}

/// A circle as four cubic arcs.
pub fn circle(cx: f64, cy: f64, r: f64) -> Vec<Seg> {
    ellipse(cx, cy, r, r)
}

/// An ellipse as four cubic arcs.
pub fn ellipse(cx: f64, cy: f64, rx: f64, ry: f64) -> Vec<Seg> {
    let (kx, ky) = (rx * KAPPA, ry * KAPPA);
    vec![
        Seg::Move(pt(cx + rx, cy)),
        Seg::Cubic(pt(cx + rx, cy + ky), pt(cx + kx, cy + ry), pt(cx, cy + ry)),
        Seg::Cubic(pt(cx - kx, cy + ry), pt(cx - rx, cy + ky), pt(cx - rx, cy)),
        Seg::Cubic(pt(cx - rx, cy - ky), pt(cx - kx, cy - ry), pt(cx, cy - ry)),
        Seg::Cubic(pt(cx + kx, cy - ry), pt(cx + rx, cy - ky), pt(cx + rx, cy)),
        Seg::Close,
    ]
}

/// A drawn edge, with where each end's marker goes: its tip and the way
/// it points.
#[derive(Debug, Clone, PartialEq)]
pub struct EdgePath {
    pub segs: Vec<Seg>,
    pub start: (f64, f64, f64, f64),
    pub end: (f64, f64, f64, f64),
}

/// How far from each side of each node the edges that meet it start to
/// turn: as far as the largest marker there needs.
#[derive(Debug, Default)]
pub struct SideReach(HashMap<(usize, usize), f64>);

impl SideReach {
    pub fn add(&mut self, node: usize, side: Option<usize>, marker: Marker) {
        let Some(side) = side else { return };
        let trim = marker.trim();
        let reach = self.0.entry((node, side)).or_insert(0.);
        if trim > 0. && trim + LEAD > *reach {
            *reach = trim + LEAD;
        }
    }

    pub fn of(&self, node: usize, side: Option<usize>) -> f64 {
        side.and_then(|s| self.0.get(&(node, s)).copied())
            .unwrap_or(0.)
    }
}

fn sign_or_one(v: f64) -> f64 {
    if v > 0. {
        1.
    } else if v < 0. {
        -1.
    } else {
        1.
    }
}

pub(crate) fn sign(v: f64) -> f64 {
    if v > 0. {
        1.
    } else if v < 0. {
        -1.
    } else {
        0.
    }
}

struct Route {
    xs: Vec<f64>,
    ys: Vec<f64>,
    axes: Vec<u8>,
}

impl Route {
    fn last(&self) -> usize {
        self.xs.len() - 1
    }

    fn aligned(&self, i: usize) -> bool {
        (self.xs[i] - self.xs[i - 1]).abs() < 0.01 || (self.ys[i] - self.ys[i - 1]).abs() < 0.01
    }

    /// The way the route heads from point i to point j: along the flow
    /// where an S joins them.
    fn unit(&self, i: usize, j: usize, axis: u8) -> (f64, f64) {
        if !self.aligned(i.max(j)) {
            return if axis == 0 {
                (0., sign_or_one(self.ys[j] - self.ys[i]))
            } else {
                (sign_or_one(self.xs[j] - self.xs[i]), 0.)
            };
        }
        let dx = self.xs[j] - self.xs[i];
        let dy = self.ys[j] - self.ys[i];
        let len = dx.hypot(dy);
        let len = if len == 0. { 1. } else { len };
        (dx / len, dy / len)
    }

    fn length(&self, i: usize) -> f64 {
        (self.xs[i] - self.xs[i - 1]).abs() + (self.ys[i] - self.ys[i - 1]).abs()
    }

    /// Whether the route turns a corner at point i.
    fn turns(&self, i: usize) -> bool {
        i > 0
            && i < self.last()
            && self.aligned(i)
            && self.aligned(i + 1)
            && self.length(i) >= 0.01
            && self.length(i + 1) >= 0.01
            && ((self.xs[i] - self.xs[i - 1]).abs() < 0.01)
                != ((self.xs[i + 1] - self.xs[i]).abs() < 0.01)
    }

    fn along(&self, i: usize, ux: f64, uy: f64) -> f64 {
        (self.xs[i] - self.xs[i - 1]).abs() * ux.abs()
            + (self.ys[i] - self.ys[i - 1]).abs() * uy.abs()
    }

    fn insert(&mut self, at: usize, x: f64, y: f64, axis: u8) {
        self.xs.insert(at, x);
        self.ys.insert(at, y);
        self.axes.insert(at, axis);
    }
}

/// Of the way from the end of a run to where it turns, how far an end
/// runs straight so that ends on one side of a node turn equally far from
/// it.
fn lead(reach: f64, trim: f64, run: f64) -> f64 {
    let room = (reach - LEAD - trim).max(0.).min(run / 4.);
    room + (reach - trim - room).min((run - room) / 4.)
}

/// Builds the path for a route, trimming both ends to leave room for
/// markers. Between two points not in line, a route is one S that leaves
/// and arrives along the flow; where the route turns a corner, it turns
/// as widely as it can. `start_reach` and `end_reach` say how far from
/// its nodes the edge starts to turn; by default, far enough to clear its
/// own marker.
#[allow(clippy::too_many_lines)] // a port of one function, kept whole to compare
pub fn route_path(
    route: &[RoutePoint],
    start_trim: f64,
    end_trim: f64,
    start_reach: Option<f64>,
    end_reach: Option<f64>,
) -> EdgePath {
    let start_reach = start_reach.unwrap_or(if start_trim > 0. {
        start_trim + LEAD
    } else {
        0.
    });
    let end_reach = end_reach.unwrap_or(if end_trim > 0. { end_trim + LEAD } else { 0. });
    let mut r = Route {
        xs: route.iter().map(|p| p.x).collect(),
        ys: route.iter().map(|p| p.y).collect(),
        axes: route.iter().map(|p| p.axis).collect(),
    };
    let last = r.last();
    let (sdx, sdy) = r.unit(0, 1, r.axes[1]);
    let (edx, edy) = r.unit(last - 1, last, r.axes[last]);
    let (sx, sy, ex, ey) = (r.xs[0], r.ys[0], r.xs[last], r.ys[last]);
    r.xs[0] += sdx * start_trim;
    r.ys[0] += sdy * start_trim;
    r.xs[last] -= edx * end_trim;
    r.ys[last] -= edy * end_trim;
    // an edge that curves into a marker runs straight a little first.
    let arrives = if end_reach > end_trim && (!r.aligned(last) || r.turns(last - 1)) {
        lead(end_reach, end_trim, r.along(last, edx, edy))
    } else {
        0.
    };
    let leaves = if start_reach > start_trim && (!r.aligned(1) || r.turns(1)) {
        lead(start_reach, start_trim, r.along(1, sdx, sdy))
    } else {
        0.
    };
    if arrives >= 1. {
        let last = r.last();
        r.insert(
            last,
            r.xs[last] - edx * arrives,
            r.ys[last] - edy * arrives,
            r.axes[last],
        );
    }
    if leaves >= 1. {
        r.insert(1, r.xs[0] + sdx * leaves, r.ys[0] + sdy * leaves, r.axes[1]);
    }

    let mut segs = vec![Seg::Move(pt(r.xs[0], r.ys[0]))];
    let (mut at_x, mut at_y) = (r.xs[0], r.ys[0]);
    let near =
        |ax: f64, ay: f64, bx: f64, by: f64| (ax - bx).abs() < 0.01 && (ay - by).abs() < 0.01;
    let last = r.last();
    for i in 1..=last {
        let (x, y) = (r.xs[i], r.ys[i]);
        if !r.aligned(i) {
            let down = r.axes[i] == 0;
            let along = if down { y - at_y } else { x - at_x };
            let k = along.abs() * ease(if down { x - at_x } else { y - at_y }, along);
            let (ux, uy) = if down {
                (0., sign(along) * k)
            } else {
                (sign(along) * k, 0.)
            };
            segs.push(Seg::Cubic(
                pt(at_x + ux, at_y + uy),
                pt(x - ux, y - uy),
                pt(x, y),
            ));
            at_x = x;
            at_y = y;
            continue;
        }
        if !r.turns(i) {
            // a point part of the way along one straight run adds nothing.
            if i < last
                && r.aligned(i + 1)
                && (x - r.xs[i - 1]) * (r.xs[i + 1] - x) + (y - r.ys[i - 1]) * (r.ys[i + 1] - y)
                    > 0.
            {
                continue;
            }
            if !near(x, y, at_x, at_y) {
                segs.push(Seg::Line(pt(x, y)));
                at_x = x;
                at_y = y;
            }
            continue;
        }
        // the turn takes all of a leg that ends at a node, and half of one
        // it shares with the next turn.
        let before = if r.turns(i - 1) {
            r.length(i) / 2.
        } else {
            r.length(i)
        };
        let after = if r.turns(i + 1) {
            r.length(i + 1) / 2.
        } else {
            r.length(i + 1)
        };
        let (ux, uy) = r.unit(i - 1, i, r.axes[i]);
        let (vx, vy) = r.unit(i, i + 1, r.axes[i + 1]);
        let (lx, ly) = (x - ux * before, y - uy * before);
        if !near(lx, ly, at_x, at_y) {
            segs.push(Seg::Line(pt(lx, ly)));
        }
        at_x = x + vx * after;
        at_y = y + vy * after;
        segs.push(Seg::Cubic(
            pt(
                x - ux * before * (1. - HANDLE),
                y - uy * before * (1. - HANDLE),
            ),
            pt(
                x + vx * after * (1. - HANDLE),
                y + vy * after * (1. - HANDLE),
            ),
            pt(at_x, at_y),
        ));
    }
    EdgePath {
        segs,
        start: (sx, sy, -sdx, -sdy),
        end: (ex, ey, edx, edy),
    }
}

/// A node's center and drawn size, for a loop beside it.
#[derive(Debug, Clone, Copy)]
pub struct LoopNode {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// A self-loop beside a node: out of the side that lies across the flow
/// and back in. `k` counts the loops already on the node, so each reaches
/// a little further. Returns the path and its label's center.
pub fn loop_path(
    c: LoopNode,
    k: usize,
    sideways: bool,
    base: f64,
    trim: f64,
    label: (f64, f64),
) -> (EdgePath, (f64, f64)) {
    #[allow(clippy::cast_precision_loss)] // a node has few loops
    let k = k as f64;
    let half = if sideways { c.w } else { c.h } / 2.;
    let spread = (half - 4.).min(8. + k * 6.);
    let reach = base + k * 8.;
    let len = reach.hypot(spread);
    let len = if len == 0. { 1. } else { len };
    let at = |out: f64, along: f64| -> Point {
        if sideways {
            pt(c.x + along, c.y + c.h / 2. + out)
        } else {
            pt(c.x + c.w / 2. + out, c.y + along)
        }
    };
    let tx = reach / len * trim;
    let ty = spread / len * trim;
    let center = if sideways {
        (c.x, c.y + c.h / 2. + reach + 4. + label.1 / 2.)
    } else {
        (c.x + c.w / 2. + reach + 4. + label.0 / 2., c.y)
    };
    let path = EdgePath {
        segs: vec![
            Seg::Move(at(0., -spread)),
            Seg::Cubic(
                at(reach, -spread * 2.),
                at(reach, spread * 2.),
                at(tx, spread + ty),
            ),
        ],
        start: if sideways {
            (c.x - spread, c.y + c.h / 2., 0., -1.)
        } else {
            (c.x + c.w / 2., c.y - spread, -1., 0.)
        },
        end: if sideways {
            (c.x + spread, c.y + c.h / 2., -spread / len, -reach / len)
        } else {
            (c.x + c.w / 2., c.y + spread, -reach / len, -spread / len)
        },
    };
    (path, center)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn route(points: &[(f64, f64)]) -> Vec<RoutePoint> {
        points
            .iter()
            .map(|&(x, y)| RoutePoint { x, y, axis: 0 })
            .collect()
    }

    #[test]
    fn draws_a_straight_edge_as_a_line_short_of_its_arrow() {
        let path = route_path(
            &route(&[(10., 0.), (10., 100.)]),
            0.,
            Marker::Arrow.trim(),
            None,
            None,
        );
        assert_eq!(
            path.segs,
            vec![Seg::Move(pt(10., 0.)), Seg::Line(pt(10., 93.))]
        );
        assert_eq!(path.end, (10., 100., 0., 1.));
    }

    #[test]
    fn joins_points_out_of_line_with_an_s_along_the_flow() {
        // pele draws this route as M0,0 C0,20 40,20 40,40 with no markers.
        let path = route_path(&route(&[(0., 0.), (40., 40.)]), 0., 0., None, None);
        assert_eq!(
            path.segs,
            vec![
                Seg::Move(pt(0., 0.)),
                Seg::Cubic(pt(0., 20.), pt(40., 20.), pt(40., 40.))
            ]
        );
    }
}
