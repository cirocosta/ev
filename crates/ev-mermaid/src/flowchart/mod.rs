//! Flowcharts: parsed, laid out with the compound layout, and drawn as
//! Pele draws them.
//!
//! The sizes, spacing, and drawing follow Pele's
//! `src/diagrams/flowchart/render.ts` and `src/svg/cluster.ts` (MIT, see
//! NOTICE).

mod parse;

use std::collections::HashMap;

pub use parse::{End, Graph, Group, Stroke as LinkStroke};

use crate::draw::{self, room, text_items};
use crate::label::{self, Label};
use crate::layout::compound::{self, CEdge, CNode, Dir, RoutePoint};
use crate::layout::layered::Options;
use crate::route::{self, LoopNode, Marker, SideReach};
use crate::scene::{Font, Item, Measure, Role, Scene, Stroke, Weight};
use crate::shapes::{self, Shape};
use crate::source::Line;
use crate::{Error, f32_of};

const NODE_FONT: Font = Font::sans(14., Weight::Regular);
const EDGE_FONT: Font = Font::sans(12., Weight::Regular);
const GROUP_FONT: Font = Font::sans(13., Weight::Regular);
const NODE_SEP: f64 = 40.;
const EDGE_SEP: f64 = 16.;
const RANK_SEP: f64 = 48.;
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
    draw_with(graph, measure, compound::layout, draw::group)
}

/// Shares flowchart shapes, labels, loops and routes with alternate layouts.
pub(crate) fn draw_with(
    graph: &Graph,
    measure: &dyn Measure,
    layout: impl FnOnce(&mut [CNode], &mut [CEdge], Dir, &Options) -> crate::layout::layered::Size,
    group: impl Fn(&CNode, &Label, &HashMap<i64, Vec<f64>>) -> (Item, Vec<Item>),
) -> Scene {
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
    for ce in cedges.iter().filter(|ce| ce.src == ce.dst) {
        // the label is centered on the node, and can reach past it both ways
        let c = &mut cnodes[ce.src];
        if sideways[ce.src] {
            c.w = c.w.max(ce.label_w);
        } else {
            c.h = c.h.max(ce.label_h);
        }
    }
    let options = Options {
        node_sep: NODE_SEP,
        edge_sep: EDGE_SEP,
        rank_sep: RANK_SEP,
        port_sep: 20.,
        head_room: Marker::Arrow.trim(),
        ..Options::default()
    };
    let size = layout(&mut cnodes, &mut cedges, graph.dir, &options);
    compound::shift(&mut cnodes, &mut cedges, PAD, PAD);
    let mut scene = Scene {
        width: f32_of((size.width + 2. * PAD).ceil()),
        height: f32_of((size.height + 2. * PAD).ceil()),
        items: Vec::new(),
    };
    let titles = draw_groups(&cnodes[..groups], &views, &cedges, &mut scene, group);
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

/// The groups first, then the nodes, as Pele lists them, sized around
/// their labels.
fn views(graph: &Graph, measure: &dyn Measure) -> (Vec<View>, Vec<CNode>) {
    let mut views = Vec::new();
    let mut cnodes = Vec::new();
    for group in &graph.groups {
        let title = label::layout(&group.title, GROUP_FONT, measure, 4000.);
        let mut c = draw::titled_group(&title);
        c.dir = group.dir;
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
        (c.label_w, c.label_h) = draw::label_room(&label);
        cedges.push(c);
        labels.push(label);
    }
    (cedges, labels)
}

/// Draws the groups' boxes and returns their titles, which go over the
/// edges.
fn draw_groups(
    groups: &[CNode],
    views: &[View],
    cedges: &[CEdge],
    scene: &mut Scene,
    group: impl Fn(&CNode, &Label, &HashMap<i64, Vec<f64>>) -> (Item, Vec<Item>),
) -> Vec<Item> {
    let crossings = if groups.is_empty() {
        HashMap::new()
    } else {
        draw::crossings(cedges)
    };
    let mut titles = Vec::new();
    for (c, view) in groups.iter().zip(views) {
        if c.w <= 0. {
            continue;
        }
        let (frame, title) = group(c, &view.label, &crossings);
        scene.items.push(frame);
        titles.extend(title);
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
    // how many loops a node has so far, and how far out their labels are
    let mut loops: HashMap<usize, (usize, f64)> = HashMap::new();
    let mut label_items = Vec::new();
    for ((edge, ce), label) in graph.edges.iter().zip(cedges).zip(labels) {
        let (mut label_x, mut label_y) = (ce.label_x, ce.label_y);
        if edge.stroke != LinkStroke::Invisible {
            let path = if ce.src == ce.dst {
                let view = &views[ce.src];
                let c = &cnodes[ce.src];
                let (k, out) = loops.entry(ce.src).or_default();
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
                if sideways[ce.src] {
                    label_y += *out;
                    *out += ce.label_h;
                } else {
                    label_x += *out;
                    *out += ce.label_w;
                }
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
            label_items.extend(draw::edge_label(label, label_x, label_y));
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::{FixedWidth, Paint};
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

    /// The boxes behind the labels of links, which cover their text.
    fn link_labels(s: &Scene) -> Vec<(f32, f32, f32, f32)> {
        let rect = |i: &Item| match i {
            Item::Rect {
                x,
                y,
                w,
                h,
                fill: Some(paint),
                ..
            } if paint.role == Role::Canvas => Some((*x, *y, x + w, y + h)),
            _ => None,
        };
        s.items.iter().filter_map(rect).collect()
    }

    #[test]
    fn labels_of_a_nodes_links_to_itself_fit_and_stay_apart() {
        let wide = "a label wider than its node";
        let tall = "several<br/>lines<br/>are<br/>taller<br/>than<br/>it";
        for dir in ["LR", "RL", "TD", "BT"] {
            for (label, links) in [(wide, 1), (tall, 1), (wide, 3), (tall, 3)] {
                let link = format!("  A -->|{label}| A\n").repeat(links);
                let s = scene(&format!("flowchart {dir}\n{link}  A --> B\n"));
                let labels = link_labels(&s);
                assert_eq!(labels.len(), links);
                for (i, a) in labels.iter().enumerate() {
                    assert!(
                        a.0 >= 0. && a.1 >= 0. && a.2 <= s.width && a.3 <= s.height,
                        "{dir} {label}: {a:?} in {} by {}",
                        s.width,
                        s.height
                    );
                    for b in &labels[..i] {
                        assert!(
                            a.0 >= b.2 || b.0 >= a.2 || a.1 >= b.3 || b.1 >= a.3,
                            "{dir} {label}: {a:?} covers {b:?}"
                        );
                    }
                }
            }
        }
    }
}
