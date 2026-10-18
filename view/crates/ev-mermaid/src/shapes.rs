//! Node shapes: their size around a label, their outline, where edges
//! meet them, and how much of a side edges may spread along.
//!
//! Ported from Pele's `src/svg/shapes.ts` (MIT, see NOTICE), for the
//! shapes that flowchart syntax names and the dots of state diagrams.

use crate::route::circle;
use crate::scene::{Item, Paint, Role, Seg, Stroke, pt};

pub const PAD_X: f64 = 18.;
pub const PAD_Y: f64 = 12.;
/// The corner radius of boxes.
pub const RADIUS: f64 = 6.;
/// Kept clear at each end of a straight side, for the corner.
const CORNER: f64 = 12.;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Shape {
    Rect,
    Rounded,
    Stadium,
    Subroutine,
    Cylinder,
    Circle,
    DoubleCircle,
    Diamond,
    Hexagon,
    /// Mermaid's asymmetric shape, `>text]`.
    Odd,
    LeanRight,
    LeanLeft,
    /// Wider at the bottom, `[/text\]`.
    TrapBottom,
    /// Wider at the top, `[\text/]`.
    TrapTop,
    /// The filled dot that starts a state diagram.
    Start,
    /// The ringed dot that ends one.
    End,
}

impl Shape {
    /// The shape a Mermaid shape name (`@{ shape: ... }`) means.
    pub fn named(name: &str) -> Option<Shape> {
        Some(match name {
            "rect" | "proc" | "process" | "rectangle" | "squareRect" => Shape::Rect,
            "rounded" | "event" | "roundedRect" => Shape::Rounded,
            "stadium" | "terminal" | "pill" => Shape::Stadium,
            "fr-rect" | "subprocess" | "subproc" | "framed-rectangle" | "subroutine" => {
                Shape::Subroutine
            }
            "cyl" | "db" | "database" | "cylinder" => Shape::Cylinder,
            "circle" | "circ" => Shape::Circle,
            "dbl-circ" | "double-circle" | "doublecircle" => Shape::DoubleCircle,
            "diam" | "decision" | "diamond" | "question" => Shape::Diamond,
            "hex" | "hexagon" | "prepare" => Shape::Hexagon,
            "odd" | "rect_left_inv_arrow" => Shape::Odd,
            "lean-r" | "lean-right" | "in-out" | "lean_right" => Shape::LeanRight,
            "lean-l" | "lean-left" | "out-in" | "lean_left" => Shape::LeanLeft,
            "trap-b" | "priority" | "trapezoid-bottom" | "trapezoid" => Shape::TrapBottom,
            "trap-t" | "manual" | "trapezoid-top" | "inv-trapezoid" | "inv_trapezoid" => {
                Shape::TrapTop
            }
            "sm-circ" | "start" | "small-circle" | "stateStart" | "f-circ" | "junction" => {
                Shape::Start
            }
            "fr-circ" | "stop" | "framed-circle" | "stateEnd" => Shape::End,
            _ => return None,
        })
    }

    pub fn has_label(self) -> bool {
        !matches!(self, Shape::Start | Shape::End)
    }

    /// The shape's size around a label `tw` by `th`, and how far its label
    /// sits below the middle.
    pub fn size(self, tw: f64, th: f64) -> (f64, f64, f64) {
        let boxed = || ((tw + 2. * PAD_X).max(2. * PAD_X + 12.), th + 2. * PAD_Y, 0.);
        let h = th + 2. * PAD_Y;
        match self {
            Shape::Rect | Shape::Rounded => boxed(),
            Shape::Stadium => (tw + h * 0.5 + 2. * PAD_X - 8., h, 0.),
            Shape::Subroutine => (tw + 2. * PAD_X + 16., h, 0.),
            Shape::Cylinder => {
                let w = (tw + 2. * PAD_X).max(56.);
                let ry = cap(w);
                (w, h + 2. * ry, ry / 2.)
            }
            Shape::Circle => {
                let d = (tw.hypot(th) + 16.).max(44.);
                (d, d, 0.)
            }
            Shape::DoubleCircle => {
                let d = (tw.hypot(th) + 26.).max(54.);
                (d, d, 0.)
            }
            Shape::Diamond => {
                let a = tw + 16.;
                let b = th + 8.;
                (a + 1.6 * b, a / 1.6 + b, 0.)
            }
            Shape::Hexagon
            | Shape::LeanRight
            | Shape::LeanLeft
            | Shape::TrapBottom
            | Shape::TrapTop => (tw + 2. * PAD_X + h / 2., h, 0.),
            Shape::Odd => (tw + 2. * PAD_X + h / 4., h, 0.),
            Shape::Start => (14., 14., 0.),
            Shape::End => (18., 18., 0.),
        }
    }

    /// The distance from the bounding box to the outline on a side (0 top,
    /// 1 right, 2 bottom, 3 left), `t` along the side from its middle.
    pub fn inset(self, w: f64, h: f64, side: usize, t: f64) -> f64 {
        let across = side & 1 == 1;
        match self {
            Shape::Circle | Shape::DoubleCircle | Shape::Start | Shape::End => {
                if across {
                    bulge(t, h / 2., w / 2.)
                } else {
                    bulge(t, w / 2., h / 2.)
                }
            }
            Shape::Stadium if across => bulge(t, h / 2., h / 2.),
            Shape::Cylinder if !across => bulge(t, w / 2., cap(w)),
            Shape::Diamond => {
                if across {
                    t.abs() * w / h
                } else {
                    t.abs() * h / w
                }
            }
            Shape::Hexagon if across => t.abs() / 2.,
            Shape::Odd if side == 3 => h / 4.,
            Shape::LeanRight | Shape::LeanLeft | Shape::TrapBottom | Shape::TrapTop if across => {
                h / 8.
            }
            _ => 0.,
        }
    }

    /// How much of a side edges may spread along, centered on its middle:
    /// the top and bottom, or the left and right when `sideways`.
    pub fn span(self, w: f64, h: f64, sideways: bool) -> f64 {
        let flat = (if sideways { h } else { w }) - 2. * CORNER;
        let flat_across = |cut: f64| {
            if sideways {
                0.
            } else {
                w - 2. * cut - 2. * CORNER
            }
        };
        let round = (if sideways { h } else { w }) * 0.6;
        match self {
            Shape::Rect | Shape::Rounded | Shape::Subroutine => flat,
            Shape::Stadium => {
                if sideways {
                    h * 0.6
                } else {
                    w - h
                }
            }
            Shape::Cylinder => {
                if sideways {
                    h - 2. * CORNER - 12.
                } else {
                    w * 0.6
                }
            }
            Shape::Circle | Shape::DoubleCircle | Shape::Diamond | Shape::Start | Shape::End => {
                round
            }
            Shape::Hexagon => {
                if sideways {
                    h * 0.5
                } else {
                    w - h / 2. - CORNER
                }
            }
            Shape::Odd => flat_across(0.),
            Shape::LeanRight | Shape::LeanLeft | Shape::TrapBottom | Shape::TrapTop => {
                flat_across(h / 4.)
            }
        }
        .max(0.)
    }

    /// The outline of the shape `w` by `h` centered at `(x, y)`.
    #[allow(clippy::many_single_char_names, clippy::too_many_lines)] // one arm per shape
    pub fn draw(self, x: f64, y: f64, w: f64, h: f64) -> Vec<Item> {
        let fill = Some(Paint::solid(Role::Surface));
        let stroke = Some(Stroke::solid(Role::Border, 1.));
        let line = |segs: Vec<Seg>| Item::Path {
            segs,
            fill: None,
            stroke,
        };
        let shape = |segs: Vec<Seg>| Item::Path { segs, fill, stroke };
        let rect = |radius: f64| {
            #[allow(clippy::cast_possible_truncation)] // scene units
            Item::Rect {
                x: (x - w / 2.) as f32,
                y: (y - h / 2.) as f32,
                w: w as f32,
                h: h as f32,
                radius: radius as f32,
                fill,
                stroke,
            }
        };
        let poly = |points: &[(f64, f64)]| {
            let mut segs: Vec<Seg> = points
                .iter()
                .enumerate()
                .map(|(i, &(px, py))| {
                    if i == 0 {
                        Seg::Move(pt(x + px, y + py))
                    } else {
                        Seg::Line(pt(x + px, y + py))
                    }
                })
                .collect();
            segs.push(Seg::Close);
            shape(segs)
        };
        let (hw, hh) = (w / 2., h / 2.);
        match self {
            Shape::Rect => vec![rect(RADIUS)],
            Shape::Rounded => vec![rect(12_f64.min(hh))],
            Shape::Stadium => vec![rect(hh)],
            Shape::Subroutine => {
                let side = hw - 8.;
                vec![
                    rect(RADIUS),
                    line(vec![
                        Seg::Move(pt(x - side, y - hh)),
                        Seg::Line(pt(x - side, y + hh)),
                        Seg::Move(pt(x + side, y - hh)),
                        Seg::Line(pt(x + side, y + hh)),
                    ]),
                ]
            }
            Shape::Cylinder => cylinder(x, y, w, h, fill, stroke),
            Shape::Circle => vec![shape(circle(x, y, hw))],
            Shape::DoubleCircle => vec![shape(circle(x, y, hw)), line(circle(x, y, hw - 5.))],
            Shape::Diamond => vec![poly(&[(0., -hh), (hw, 0.), (0., hh), (-hw, 0.)])],
            Shape::Hexagon => {
                let m = h / 4.;
                vec![poly(&[
                    (-hw + m, -hh),
                    (hw - m, -hh),
                    (hw, 0.),
                    (hw - m, hh),
                    (-hw + m, hh),
                    (-hw, 0.),
                ])]
            }
            Shape::Odd => {
                let notch = h / 4.;
                vec![poly(&[
                    (-hw, -hh),
                    (hw, -hh),
                    (hw, hh),
                    (-hw, hh),
                    (-hw + notch, 0.),
                ])]
            }
            Shape::LeanRight => {
                let s = h / 4.;
                vec![poly(&[(-hw + s, -hh), (hw, -hh), (hw - s, hh), (-hw, hh)])]
            }
            Shape::LeanLeft => {
                let s = h / 4.;
                vec![poly(&[(-hw, -hh), (hw - s, -hh), (hw, hh), (-hw + s, hh)])]
            }
            Shape::TrapBottom => {
                let s = h / 4.;
                vec![poly(&[(-hw + s, -hh), (hw - s, -hh), (hw, hh), (-hw, hh)])]
            }
            Shape::TrapTop => {
                let s = h / 4.;
                vec![poly(&[(-hw, -hh), (hw, -hh), (hw - s, hh), (-hw + s, hh)])]
            }
            Shape::Start => vec![Item::Path {
                segs: circle(x, y, hw),
                fill: Some(Paint::solid(Role::Line)),
                stroke: Some(Stroke::solid(Role::Line, 1.)),
            }],
            Shape::End => vec![
                shape(circle(x, y, hw)),
                Item::Path {
                    segs: circle(x, y, hw - 4.),
                    fill: Some(Paint::solid(Role::Line)),
                    stroke: None,
                },
            ],
        }
    }
}

/// How far an ellipse's outline has fallen away from its bounding box,
/// `t` from the middle of a side `half` long.
fn bulge(t: f64, half: f64, depth: f64) -> f64 {
    let k = (t.abs() / half).min(1.);
    depth * (1. - (1. - k * k).sqrt())
}

/// The height of a cylinder's elliptical cap, by its width.
fn cap(w: f64) -> f64 {
    (w / 14.).clamp(6., 12.)
}

fn cylinder(
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    fill: Option<Paint>,
    stroke: Option<Stroke>,
) -> Vec<Item> {
    const K: f64 = 0.552_284_75;
    let rx = w / 2.;
    let ry = cap(w);
    let top = y - h / 2. + ry;
    let bottom = y + h / 2. - ry;
    // half ellipses through (x, cy - ry) or (x, cy + ry), as two arcs each.
    let half = |cy: f64, from: f64, dir: f64| -> [Seg; 2] {
        let (sx, ex) = (x + from * rx, x - from * rx);
        [
            Seg::Cubic(
                pt(sx, cy + dir * ry * K),
                pt(x + from * rx * K, cy + dir * ry),
                pt(x, cy + dir * ry),
            ),
            Seg::Cubic(
                pt(x - from * rx * K, cy + dir * ry),
                pt(ex, cy + dir * ry * K),
                pt(ex, cy),
            ),
        ]
    };
    let mut body = vec![Seg::Move(pt(x - rx, top))];
    body.extend(half(top, -1., -1.));
    body.push(Seg::Line(pt(x + rx, bottom)));
    body.extend(half(bottom, 1., 1.));
    body.push(Seg::Close);
    let mut rim = vec![Seg::Move(pt(x - rx, top))];
    rim.extend(half(top, -1., 1.));
    vec![
        Item::Path {
            segs: body,
            fill,
            stroke,
        },
        Item::Path {
            segs: rim,
            fill: None,
            stroke,
        },
    ]
}

/// The side of a node's layout box that a route end lies on: 0 top, 1
/// right, 2 bottom, 3 left.
pub fn end_side(px: f64, py: f64, cx: f64, cy: f64, w: f64, h: f64) -> Option<usize> {
    let (dx, dy) = (px - cx, py - cy);
    if (dy.abs() - h / 2.).abs() < 0.5 {
        return Some(if dy < 0. { 0 } else { 2 });
    }
    if (dx.abs() - w / 2.).abs() < 0.5 {
        return Some(if dx < 0. { 3 } else { 1 });
    }
    None
}
