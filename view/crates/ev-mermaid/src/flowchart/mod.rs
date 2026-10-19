//! Flowcharts: parsed, laid out with the compound layout, and drawn as
//! Pele draws them.
//!
//! The sizes, spacing, and drawing follow Pele's
//! `src/diagrams/flowchart/render.ts` and `src/svg/cluster.ts` (MIT, see
//! NOTICE).

mod parse;

use std::collections::HashMap;

pub use parse::{End, Graph, Stroke as LinkStroke};

use crate::label::{self, Label};
use crate::layout::compound::{self, CEdge, CNode, Dir, RoutePoint};
use crate::layout::layered::Options;
use crate::route::{self, LoopNode, Marker, SideReach};
use crate::scene::{Anchor, Font, Item, Measure, Paint, Role, Scene, Stroke, Weight, pt};
use crate::shapes::{self, Shape};
use crate::source::Line;
use crate::{Error, f32_of};

pub const NODE_FONT: Font = Font::sans(14., Weight::Regular);
pub const EDGE_FONT: Font = Font::sans(12., Weight::Regular);
pub const GROUP_FONT: Font = Font::sans(13., Weight::Regular);
const NODE_SEP: f64 = 40.;
const EDGE_SEP: f64 = 16.;
const RANK_SEP: f64 = 48.;
const GROUP_PAD: f64 = 20.;
const LOOP: f64 = 26.;
const WRAP: f64 = 200.;
/// The room around the drawing.
const PAD: f64 = 8.;

pub fn parse(lines: &[Line]) -> Result<Graph, Error> {
    parse::parse(lines)
}

/// What is drawn for one node of the layout: a group or a shape.
struct View {
    label: Label,
    shape: Option<Shape>,
    w: f64,
    h: f64,
    dy: f64,
}

/// Lays out and draws a parsed flowchart.
pub fn draw(graph: &Graph, measure: &dyn Measure) -> Scene {
    let groups = graph.groups.len();
    let (views, mut cnodes) = views(graph, measure);
    let sideways: Vec<bool> = (0..cnodes.len())
        .map(|i| flows_sideways(&cnodes, i, graph.dir))
        .collect();
    for (i, view) in views.iter().enumerate() {
        cnodes[i].span = match view.shape {
            None => f64::INFINITY,
            Some(shape) => shape.span(view.w, view.h, sideways[i]),
        };
    }
    let (mut cedges, labels) = edges(graph, measure, &sideways, &mut cnodes);
    let options = Options {
        node_sep: NODE_SEP,
        edge_sep: EDGE_SEP,
        rank_sep: RANK_SEP,
        port_sep: 20.,
        head_room: Marker::Arrow.trim(),
        ..Options::default()
    };
    let size = compound::layout(&mut cnodes, &mut cedges, graph.dir, &options);
    compound::shift(&mut cnodes, &mut cedges, PAD, PAD);
    let mut scene = Scene {
        width: f32_of((size.width + 2. * PAD).ceil()),
        height: f32_of((size.height + 2. * PAD).ceil()),
        items: Vec::new(),
    };
    let titles = draw_groups(&cnodes[..groups], &views, &cedges, &mut scene);
    draw_edges(
        graph, &cnodes, &cedges, &views, &sideways, &labels, &mut scene,
    );
    // titles go over the edges that enter their group through them.
    scene.items.extend(titles);
    for (c, view) in cnodes.iter().zip(&views).skip(groups) {
        let Some(shape) = view.shape else { continue };
        scene.items.extend(shape.draw(c.x, c.y, view.w, view.h));
        scene
            .items
            .extend(text_items(&view.label, c.x, c.y + view.dy, Role::Text));
    }
    scene
}

/// Room for a label: its size and padding, or none without one.
fn room(size: f64, pad: f64) -> f64 {
    if size > 0. { size + pad } else { 0. }
}

/// The groups first, then the nodes, as Pele lists them, sized around
/// their labels.
fn views(graph: &Graph, measure: &dyn Measure) -> (Vec<View>, Vec<CNode>) {
    let mut views = Vec::new();
    let mut cnodes = Vec::new();
    for group in &graph.groups {
        let title = label::layout(&group.title, GROUP_FONT, measure, 4000.);
        let mut c = CNode::new(0., 0.);
        c.is_group = true;
        c.dir = group.dir;
        c.pad_x = GROUP_PAD;
        c.pad_top = if title.height > 0. {
            title.height + 16.
        } else {
            GROUP_PAD
        };
        c.pad_bottom = GROUP_PAD;
        c.min_w = title.width + 2. * GROUP_PAD - 12.;
        c.parent = group.parent;
        views.push(View {
            label: title,
            shape: None,
            w: 0.,
            h: 0.,
            dy: 0.,
        });
        cnodes.push(c);
    }
    for node in &graph.nodes {
        let text = if node.shape.has_label() {
            node.label.as_str()
        } else {
            ""
        };
        let label = label::layout(text, NODE_FONT, measure, WRAP);
        let (w, h, dy) = node.shape.size(label.width, label.height);
        let mut c = CNode::new(w, h);
        c.parent = node.group;
        views.push(View {
            label,
            shape: Some(node.shape),
            w,
            h,
            dy,
        });
        cnodes.push(c);
    }
    for (i, c) in cnodes.iter_mut().enumerate() {
        c.seq = i;
    }
    (views, cnodes)
}

/// The layout's edges and their labels. A self loop sits beside its
/// node, across the flow, and the node's box grows to hold it.
fn edges(
    graph: &Graph,
    measure: &dyn Measure,
    sideways: &[bool],
    cnodes: &mut [CNode],
) -> (Vec<CEdge>, Vec<Label>) {
    let groups = graph.groups.len();
    let index = |end: End| match end {
        End::Group(g) => g,
        End::Node(n) => groups + n,
    };
    let mut cedges = Vec::new();
    let mut labels = Vec::new();
    for edge in &graph.edges {
        let (src, dst) = (index(edge.from), index(edge.to));
        let label = label::layout(&edge.label, EDGE_FONT, measure, WRAP);
        if src == dst {
            if sideways[src] {
                cnodes[src].h += 2. * (LOOP + room(label.height, 8.));
            } else {
                cnodes[src].w += 2. * (LOOP + room(label.width, 12.));
            }
        }
        let mut c = CEdge::new(src, dst);
        c.minlen = edge.length;
        c.label_w = room(label.width, 12.);
        c.label_h = room(label.height, 4.);
        cedges.push(c);
        labels.push(label);
    }
    (cedges, labels)
}

/// Draws the groups' boxes and returns their titles, which go over the
/// edges.
fn draw_groups(groups: &[CNode], views: &[View], cedges: &[CEdge], scene: &mut Scene) -> Vec<Item> {
    let crossings = if groups.is_empty() {
        HashMap::new()
    } else {
        crossings(cedges)
    };
    let mut titles = Vec::new();
    for (c, view) in groups.iter().zip(views) {
        if c.w <= 0. {
            continue;
        }
        scene.items.push(Item::Rect {
            x: f32_of(c.x - c.w / 2.),
            y: f32_of(c.y - c.h / 2.),
            w: f32_of(c.w),
            h: f32_of(c.h),
            radius: f32_of(shapes::RADIUS),
            fill: Some(Paint {
                role: Role::SurfaceAlt,
                alpha: 0.5,
            }),
            stroke: Some(Stroke::solid(Role::Border, 1.)),
        });
        let x = title_x(c, view.label.width, &crossings);
        let y = c.y - c.h / 2. + 8. + view.label.height / 2.;
        titles.extend(text_items(&view.label, x, y, Role::Muted));
    }
    titles
}

/// Whether the level that holds node `i` runs across.
fn flows_sideways(cnodes: &[CNode], i: usize, root: Dir) -> bool {
    let mut dir = None;
    let mut at = cnodes[i].parent;
    let mut hops = 0;
    while let Some(p) = at {
        if dir.is_some() || hops > cnodes.len() {
            break;
        }
        dir = cnodes[p].dir;
        at = cnodes[p].parent;
        hops += 1;
    }
    !dir.unwrap_or(root).vertical()
}

fn draw_edges(
    graph: &Graph,
    cnodes: &[CNode],
    cedges: &[CEdge],
    views: &[View],
    sideways: &[bool],
    labels: &[Label],
    scene: &mut Scene,
) {
    let side = |p: RoutePoint, c: &CNode| shapes::end_side(p.x, p.y, c.x, c.y, c.w, c.h);
    let mut reach = SideReach::default();
    for (edge, ce) in graph.edges.iter().zip(cedges) {
        if ce.src == ce.dst || edge.stroke == LinkStroke::Invisible || ce.route.len() < 2 {
            continue;
        }
        let last = ce.route[ce.route.len() - 1];
        reach.add(ce.src, side(ce.route[0], &cnodes[ce.src]), edge.tail);
        reach.add(ce.dst, side(last, &cnodes[ce.dst]), edge.head);
    }
    let mut loops: HashMap<usize, usize> = HashMap::new();
    let mut label_items = Vec::new();
    for ((edge, ce), label) in graph.edges.iter().zip(cedges).zip(labels) {
        let (mut label_x, mut label_y) = (ce.label_x, ce.label_y);
        if edge.stroke != LinkStroke::Invisible {
            let path = if ce.src == ce.dst {
                let view = &views[ce.src];
                let c = &cnodes[ce.src];
                let k = loops.entry(ce.src).or_insert(0);
                let (path, center) = route::loop_path(
                    LoopNode {
                        x: c.x,
                        y: c.y,
                        w: view.w,
                        h: view.h,
                    },
                    *k,
                    sideways[ce.src],
                    LOOP,
                    edge.head.trim(),
                    (ce.label_w, ce.label_h),
                );
                *k += 1;
                (label_x, label_y) = center;
                path
            } else if ce.route.len() >= 2 {
                let mut r = ce.route.clone();
                let last = r.len() - 1;
                let leaves = reach.of(ce.src, side(r[0], &cnodes[ce.src]));
                let arrives = reach.of(ce.dst, side(r[last], &cnodes[ce.dst]));
                inset_end(&mut r[0], &views[ce.src], &cnodes[ce.src]);
                inset_end(&mut r[last], &views[ce.dst], &cnodes[ce.dst]);
                route::route_path(
                    &r,
                    edge.tail.trim(),
                    edge.head.trim(),
                    Some(leaves),
                    Some(arrives),
                )
            } else {
                continue;
            };
            let stroke = Stroke {
                role: Role::Line,
                width: if edge.stroke == LinkStroke::Thick {
                    2.5
                } else {
                    1.
                },
                dash: (edge.stroke == LinkStroke::Dotted).then_some((3., 4.)),
            };
            scene.items.push(Item::Path {
                segs: path.segs,
                fill: None,
                stroke: Some(stroke),
            });
            let (sx, sy, sdx, sdy) = path.start;
            let (ex, ey, edx, edy) = path.end;
            scene
                .items
                .extend(edge.tail.draw(sx, sy, sdx, sdy, Role::Line));
            scene
                .items
                .extend(edge.head.draw(ex, ey, edx, edy, Role::Line));
        }
        if label.width > 0. {
            // the label sits on a patch of the background, so the line stops
            // short of its text.
            let w = label.width + 8.;
            label_items.push(Item::Rect {
                x: f32_of(label_x - w / 2.),
                y: f32_of(label_y - label.height / 2.),
                w: f32_of(w),
                h: f32_of(label.height),
                radius: 3.,
                fill: Some(Paint::solid(Role::Canvas)),
                stroke: None,
            });
            label_items.extend(text_items(label, label_x, label_y, Role::Text));
        }
    }
    scene.items.extend(label_items);
}

/// Moves a route end from a node's layout box onto the outline of the
/// shape drawn in it.
fn inset_end(p: &mut RoutePoint, view: &View, c: &CNode) {
    let Some(shape) = view.shape else { return };
    match shapes::end_side(p.x, p.y, c.x, c.y, c.w, c.h) {
        Some(side @ (0 | 2)) => {
            let amount = shape.inset(view.w, view.h, side, p.x - c.x) + (c.h - view.h) / 2.;
            p.y += if side == 0 { amount } else { -amount };
        }
        Some(side) => {
            let amount = shape.inset(view.w, view.h, side, p.y - c.y) + (c.w - view.w) / 2.;
            p.x += if side == 3 { amount } else { -amount };
        }
        None => {}
    }
}

/// The x of every route point, by its rounded y: where edges cross the
/// top borders of groups.
pub(crate) fn crossings(cedges: &[CEdge]) -> HashMap<i64, Vec<f64>> {
    let mut out: HashMap<i64, Vec<f64>> = HashMap::new();
    for e in cedges {
        for p in &e.route {
            #[allow(clippy::cast_possible_truncation)] // diagram coordinates are small
            out.entry(p.y.round() as i64).or_default().push(p.x);
        }
    }
    out
}

/// Where a group's title sits along its top so that edges entering there
/// do not cross it: at the left, the middle, or the right.
pub(crate) fn title_x(c: &CNode, width: f64, crossings: &HashMap<i64, Vec<f64>>) -> f64 {
    let left = c.x - c.w / 2.;
    let half = width / 2.;
    let candidates = [
        left + GROUP_PAD - 6. + half,
        c.x,
        left + c.w - GROUP_PAD + 6. - half,
    ];
    if width == 0. {
        return c.x;
    }
    #[allow(clippy::cast_possible_truncation)] // diagram coordinates are small
    let Some(xs) = crossings.get(&((c.y - c.h / 2.).round() as i64)) else {
        return candidates[0];
    };
    let mut best = candidates[0];
    let mut best_gap = -1.;
    for x in candidates {
        let gap = xs
            .iter()
            .filter(|&&cx| cx > left && cx < left + c.w)
            .map(|cx| (cx - x).abs() - half)
            .fold(f64::INFINITY, f64::min);
        if gap >= 6. {
            return x;
        }
        if gap > best_gap + 0.5 {
            best_gap = gap;
            best = x;
        }
    }
    best
}

/// A label's lines as text items centered at `(x, y)`.
pub(crate) fn text_items(label: &Label, x: f64, y: f64, role: Role) -> Vec<Item> {
    let Some(font) = label.font else {
        return Vec::new();
    };
    label
        .line_centers(y)
        .map(|(cy, line)| {
            let p = pt(x, cy);
            Item::Text {
                x: p.x,
                y: p.y,
                text: line.to_string(),
                font,
                role,
                anchor: Anchor::Middle,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::FixedWidth;
    use crate::source::prepare;

    fn scene(source: &str) -> Scene {
        draw(
            &parse(&prepare(source).expect("prepares")).expect("parses"),
            &FixedWidth(0.6),
        )
    }

    #[test]
    fn draws_nodes_edges_and_labels() {
        let s = scene("flowchart TD\n  A[Start] -->|go| B(End)\n");
        let texts: Vec<_> = s.texts().collect();
        assert_eq!(texts, ["go", "Start", "End"]);
        assert!(s.width > 0. && s.height > 0.);
        let paths = s
            .items
            .iter()
            .filter(|i| {
                matches!(
                    i,
                    Item::Path {
                        stroke: Some(_),
                        fill: None,
                        ..
                    }
                )
            })
            .count();
        assert_eq!(paths, 1, "one edge line");
    }

    #[test]
    fn draws_groups_under_their_nodes() {
        let s = scene("flowchart LR\n  x --> s\n  subgraph s [Services]\n    a --> b\n  end\n");
        let group = s.items.iter().position(|i| {
            matches!(
                i,
                Item::Rect {
                    fill: Some(Paint {
                        role: Role::SurfaceAlt,
                        ..
                    }),
                    ..
                }
            )
        });
        let node = s
            .items
            .iter()
            .position(|i| matches!(i, Item::Text { text, .. } if text == "a"));
        assert!(group.expect("a group") < node.expect("a node"));
        assert!(s.texts().any(|t| t == "Services"));
    }
}
