//! ER diagrams: entities drawn as tables with a header band and striped
//! attribute rows, and relationships with crow's-foot markers at their
//! ends, laid out with the compound layout that flowcharts use.
//!
//! The sizes, spacing, and drawing are ported from Pele's
//! `src/diagrams/er/render.ts`, `markers.ts`, and
//! `src/diagrams/common/generics.ts` (MIT, see NOTICE).

#![allow(clippy::many_single_char_names, clippy::similar_names)] // geometry reads best short

mod parse;

use std::collections::HashMap;

pub use parse::{Cardinality, Diagram};

use crate::label::{self, Label};
use crate::layout::compound::{self, CEdge, CNode, Dir, RoutePoint};
use crate::layout::layered::Options;
use crate::route::{self, circle};
use crate::scene::{Anchor, Font, Item, Measure, Paint, Role, Scene, Seg, Stroke, Weight, pt};
use crate::shapes::RADIUS;
use crate::source::Line;
use crate::{Error, f32_of};

const NAME: Font = Font::sans(14., Weight::Regular);
const ROW: Font = Font::sans(12., Weight::Regular);
const KEY: Font = Font::sans(11., Weight::Regular);
const EDGE: Font = Font::sans(12., Weight::Regular);
const NODE_SEP: f64 = 48.;
const EDGE_SEP: f64 = 20.;
const RANK_SEP: f64 = 64.;
const LOOP: f64 = 28.;
const LOOP_BAND: f64 = 38.;
const MIN_WIDTH: f64 = 96.;
const BOX_PAD_X: f64 = 18.;
const BOX_PAD_Y: f64 = 12.;
const HEAD_PAD_Y: f64 = 9.;
const CELL_PAD_X: f64 = 12.;
const CELL_GAP: f64 = 16.;
const ROW_PAD: f64 = 9.;
const COMMENT_WRAP: f64 = 260.;
const NO_WRAP: f64 = 1e6;
const PORT_GAP: f64 = 18.;
const PORT_MARGIN: f64 = 14.;
const PAD: f64 = 8.;
const GROUP_PAD: f64 = 20.;
/// How far a marker reaches back along its line from the box it touches.
const MARKER_LENGTH: f64 = 18.;

pub fn parse(lines: &[Line]) -> Result<Diagram, Error> {
    parse::parse(lines)
}

/// Lays out and draws a parsed ER diagram.
pub fn draw(diagram: &Diagram, measure: &dyn Measure) -> Scene {
    layout(diagram, measure).scene
}

/// A table's cells for one attribute: type, name, keys, comment.
struct Row {
    cells: [Label; 4],
    h: f64,
}

struct View {
    label: Label,
    w: f64,
    h: f64,
    head_h: f64,
    rows: Vec<Row>,
    /// The left edge of each column, from the left of the box.
    cols: Vec<f64>,
    /// Whether self relationships loop out of the bottom rather than the
    /// right.
    below: bool,
}

/// A relationship from an entity to itself, and the stretch of the side
/// it loops out of.
#[derive(Clone)]
struct Loop {
    label_w: f64,
    label_h: f64,
    band: f64,
    at: f64,
}

/// Where each entity went, for tests to compare with Pele, and the scene
/// drawn from it.
pub struct Laid {
    pub scene: Scene,
    /// Each entity's name, center, and drawn size.
    pub nodes: Vec<(String, f64, f64, f64, f64)>,
    /// Each drawn relationship's path.
    pub paths: Vec<Vec<Seg>>,
}

/// Turns `List~int~` into `List<int>`, as Mermaid does; the brackets come
/// back as entities so that the label reader keeps them as text.
fn cell_text(raw: &str) -> String {
    if !raw.contains('~') {
        return raw.to_string();
    }
    let tildes = |s: &str| s.matches('~').count();
    let pair = |s: &str| -> String {
        let count = tildes(s);
        if count <= 1 {
            return s.to_string();
        }
        let lead = count % 2 != 0 && s.starts_with('~');
        let mut chars: Vec<char> = s.chars().collect();
        let at: Vec<usize> = chars
            .iter()
            .enumerate()
            .skip(usize::from(lead))
            .filter(|(_, c)| **c == '~')
            .map(|(i, _)| i)
            .collect();
        let (mut lo, mut hi) = (0, at.len().saturating_sub(1));
        while lo < hi {
            chars[at[lo]] = '<';
            chars[at[hi]] = '>';
            lo += 1;
            hi -= 1;
        }
        chars.into_iter().collect()
    };
    let sets: Vec<&str> = raw
        .split_inclusive(',')
        .flat_map(|s| match s.strip_suffix(',') {
            Some(head) => vec![head, ","],
            None => vec![s],
        })
        .collect();
    let mut output: Vec<String> = Vec::new();
    let mut i = 0;
    while i < sets.len() {
        let mut set = sets[i].to_string();
        if set == ","
            && i > 0
            && i + 1 < sets.len()
            && tildes(sets[i - 1]) == 1
            && tildes(sets[i + 1]) == 1
        {
            set = format!("{},{}", sets[i - 1], sets[i + 1]);
            i += 1;
            output.pop();
        }
        output.push(pair(&set));
        i += 1;
    }
    output.join("").replace('<', "&lt;").replace('>', "&gt;")
}

fn round(v: f64) -> f64 {
    // JavaScript's Math.round: halves round up.
    (v + 0.5).floor()
}

fn size_entity(
    entity: &parse::Entity,
    loops: &mut [Loop],
    horizontal: bool,
    measure: &dyn Measure,
) -> (View, CNode) {
    let name = if entity.alias.is_empty() {
        &entity.name
    } else {
        &entity.alias
    };
    let label = label::layout_markdown(name, NAME, measure, 240.);
    let below = !loops.is_empty() && horizontal;
    let mut reach: f64 = 0.;
    let mut bands = 0.;
    for l in loops.iter_mut() {
        l.band = LOOP_BAND.max(if below {
            l.label_w + 12.
        } else {
            l.label_h + 6.
        });
        bands += l.band;
        reach = reach.max(if below { l.label_h } else { l.label_w });
    }
    let min_w = MIN_WIDTH.max(if below { bands + 8. } else { 0. });
    let name_h = label.height.max(round(f64::from(NAME.size) * 1.5));
    let mut view = View {
        label,
        w: 0.,
        h: 0.,
        head_h: 0.,
        rows: Vec::new(),
        cols: Vec::new(),
        below,
    };
    if entity.attributes.is_empty() {
        view.w = (view.label.width + 2. * BOX_PAD_X).max(min_w);
        view.h = (name_h + 2. * BOX_PAD_Y).max(if below { 0. } else { bands + 8. });
    } else {
        let row_line = round(f64::from(ROW.size) * 1.5);
        let mut widths = [0.; 4];
        for a in &entity.attributes {
            let cells = [
                label::layout_markdown(&cell_text(&a.kind), ROW, measure, NO_WRAP),
                label::layout_markdown(&cell_text(&a.name), ROW, measure, NO_WRAP),
                label::layout(&a.keys.join(", "), KEY, measure, NO_WRAP),
                label::layout_markdown(&cell_text(&a.comment), ROW, measure, COMMENT_WRAP),
            ];
            let mut h = row_line;
            for (k, cell) in cells.iter().enumerate() {
                widths[k] = f64::max(widths[k], cell.width);
                h = h.max(cell.height);
            }
            view.rows.push(Row {
                cells,
                h: h + ROW_PAD,
            });
            view.h += h + ROW_PAD;
        }
        let mut columns = 0.;
        let mut inner = 0.;
        for &w in &widths {
            if w == 0. {
                continue;
            }
            inner += w + if columns > 0. { CELL_GAP } else { 0. };
            columns += 1.;
        }
        view.w = (inner + 2. * CELL_PAD_X)
            .max(view.label.width + 2. * BOX_PAD_X)
            .max(min_w);
        // a box wider than its table shares the spare width between columns.
        let spare = if columns > 0. {
            (view.w - inner - 2. * CELL_PAD_X) / columns
        } else {
            0.
        };
        let mut x = CELL_PAD_X;
        for &w in &widths {
            view.cols.push(x);
            if w > 0. {
                x += w + spare + CELL_GAP;
            }
        }
        view.head_h = name_h + 2. * HEAD_PAD_Y;
        view.h += view.head_h;
    }
    // the layout keeps a node centered in its box, so room for loops goes
    // on both sides.
    let room = if loops.is_empty() {
        0.
    } else {
        2. * (MARKER_LENGTH + LOOP * 0.75 + 10. + reach)
    };
    let c = if below {
        CNode::new(view.w, view.h + room)
    } else {
        CNode::new(view.w + room, view.h)
    };
    (view, c)
}

/// What is drawn for one node of the layout: a subgraph, by index, or an
/// entity.
#[derive(Clone, Copy)]
enum Node {
    Group(usize),
    Entity(usize),
}

/// The layout's nodes: the subgraphs, the last closed first, as Pele lists
/// them, then the entities that are not named like a subgraph. Returns
/// the nodes, each node's parent, and each entity's node.
fn nodes(diagram: &Diagram) -> (Vec<Node>, Vec<Option<usize>>, Vec<usize>) {
    let groups = &diagram.groups;
    let mut nodes: Vec<Node> = (0..groups.len()).rev().map(Node::Group).collect();
    let group_node: HashMap<&str, usize> = nodes
        .iter()
        .enumerate()
        .filter_map(|(i, n)| match n {
            Node::Group(g) => Some((groups[*g].id.as_str(), i)),
            Node::Entity(_) => None,
        })
        .collect();
    // a name belongs to the first subgraph that holds it, the inner one.
    let mut parent_of: HashMap<&str, &str> = HashMap::new();
    for g in groups.iter().rev() {
        for name in &g.nodes {
            parent_of.insert(name.as_str(), g.id.as_str());
        }
    }
    let mut entity_node = vec![0; diagram.entities.len()];
    for (e, entity) in diagram.entities.iter().enumerate() {
        // a name that is also a subgraph's stands for the subgraph.
        entity_node[e] = if let Some(&g) = group_node.get(entity.name.as_str()) {
            g
        } else {
            nodes.push(Node::Entity(e));
            nodes.len() - 1
        };
    }
    let name_of = |n: &Node| match n {
        Node::Group(g) => groups[*g].id.as_str(),
        Node::Entity(e) => diagram.entities[*e].name.as_str(),
    };
    let parents = nodes
        .iter()
        .map(|n| {
            parent_of
                .get(name_of(n))
                .and_then(|p| group_node.get(p).copied())
        })
        .collect();
    (nodes, parents, entity_node)
}

/// Lays out a parsed ER diagram.
#[allow(clippy::too_many_lines)] // a port of one function, kept whole to compare
pub fn layout(diagram: &Diagram, measure: &dyn Measure) -> Laid {
    let (nodes, parents, entity_node) = nodes(diagram);
    let n = nodes.len();
    let mut cedges = Vec::new();
    let mut labels = Vec::new();
    let mut loops: Vec<Vec<Loop>> = vec![Vec::new(); n];
    let mut loop_of: Vec<Option<usize>> = Vec::new();
    let mut ends = Vec::new();
    for r in &diagram.relationships {
        let (a, b) = (entity_node[r.a], entity_node[r.b]);
        ends.push((a, b));
        let label = label::layout_markdown(&r.label, EDGE, measure, 200.);
        let mut c = CEdge::new(a, b);
        c.label_w = if label.width > 0. {
            label.width + 12.
        } else {
            0.
        };
        c.label_h = if label.height > 0. {
            label.height + 4.
        } else {
            0.
        };
        if a == b {
            loop_of.push(Some(loops[a].len()));
            loops[a].push(Loop {
                label_w: label.width,
                label_h: label.height,
                band: 0.,
                at: 0.,
            });
        } else {
            loop_of.push(None);
        }
        cedges.push(c);
        labels.push(label);
    }
    let dir_of = |name: Option<&str>| match name {
        Some("BT") => Dir::BottomTop,
        Some("LR") => Dir::LeftRight,
        Some("RL") => Dir::RightLeft,
        _ => Dir::TopBottom,
    };
    // the direction a node is laid out in: its nearest subgraph's that sets
    // one, or the diagram's.
    let horizontal = |i: usize| {
        let mut at = parents[i];
        for _ in 0..n {
            let Some(p) = at else { break };
            if let Node::Group(g) = nodes[p]
                && let Some(d) = &diagram.groups[g].dir
            {
                return matches!(d.as_str(), "LR" | "RL");
            }
            at = parents[p];
        }
        matches!(diagram.direction.as_str(), "LR" | "RL")
    };
    let mut views = Vec::new();
    let mut cnodes = Vec::new();
    for (i, node) in nodes.iter().enumerate() {
        let (view, mut c) = match *node {
            Node::Group(g) => size_group(&diagram.groups[g], measure, dir_of),
            Node::Entity(e) => {
                size_entity(&diagram.entities[e], &mut loops[i], horizontal(i), measure)
            }
        };
        c.seq = i;
        c.parent = parents[i];
        views.push(view);
        cnodes.push(c);
    }
    let options = Options {
        node_sep: NODE_SEP,
        edge_sep: EDGE_SEP,
        rank_sep: RANK_SEP,
        port_sep: 24.,
        ..Options::default()
    };
    let size = compound::layout(
        &mut cnodes,
        &mut cedges,
        dir_of(Some(diagram.direction.as_str())),
        &options,
    );
    spread_ends(&mut cedges, &cnodes, &views);
    // a subgraph gets its size from the layout, so its loops hang outside it.
    let mut layout_width = size.width;
    for (i, own) in loops.iter().enumerate() {
        if cnodes[i].is_group && !own.is_empty() {
            let reach = own.iter().map(|l| l.label_w).fold(0., f64::max);
            let c = &cnodes[i];
            layout_width =
                layout_width.max(c.x + c.w / 2. + MARKER_LENGTH + LOOP * 0.75 + 10. + reach);
        }
    }
    compound::shift(&mut cnodes, &mut cedges, PAD, PAD);
    let width = (layout_width + 2. * PAD).ceil();
    let height = (size.height + 2. * PAD).ceil();

    let crossings = if cnodes.iter().any(|c| c.is_group) {
        crate::flowchart::crossings(&cedges)
    } else {
        HashMap::new()
    };
    let mut clusters = Vec::new();
    let mut nodes_out = Vec::new();
    for (c, view) in cnodes.iter().zip(views.iter_mut()) {
        if c.is_group {
            view.w = c.w;
            view.h = c.h;
            draw_group(c, view, &crossings, &mut clusters);
        } else {
            draw_entity(c, view, &mut nodes_out);
        }
    }
    // self relationships share the side they loop out of, squeezed if it
    // is too short for them.
    for (i, own) in loops.iter_mut().enumerate() {
        if own.is_empty() {
            continue;
        }
        let total: f64 = own.iter().map(|l| l.band).sum();
        let view = &views[i];
        let scale = (((if view.below { view.w } else { view.h }) - 8.).max(0.) / total).min(1.);
        let mut at = -total * scale / 2.;
        for l in own.iter_mut() {
            l.band *= scale;
            l.at = at + l.band / 2.;
            at += l.band;
        }
    }
    let (edges_out, labels_out, paths) = draw_edges(
        diagram,
        &ends,
        &mut cedges,
        &cnodes,
        &views,
        &loops,
        &loop_of,
        &labels,
    );
    let laid_nodes = nodes
        .iter()
        .zip(cnodes.iter().zip(&views))
        .filter_map(|(node, (c, v))| match *node {
            Node::Entity(e) => Some((diagram.entities[e].name.clone(), c.x, c.y, v.w, v.h)),
            Node::Group(_) => None,
        })
        .collect();
    Laid {
        scene: Scene {
            width: f32_of(width),
            height: f32_of(height),
            items: clusters
                .into_iter()
                .chain(edges_out)
                .chain(labels_out)
                .chain(nodes_out)
                .collect(),
        },
        nodes: laid_nodes,
        paths,
    }
}

fn size_group(
    group: &parse::Group,
    measure: &dyn Measure,
    dir_of: impl Fn(Option<&str>) -> Dir,
) -> (View, CNode) {
    let label = label::layout_markdown(&group.title, NAME, measure, 4000.);
    let mut c = CNode::new(0., 0.);
    c.is_group = true;
    c.dir = group.dir.as_deref().map(|d| dir_of(Some(d)));
    c.pad_x = GROUP_PAD;
    c.pad_top = if label.height > 0. {
        label.height + 16.
    } else {
        GROUP_PAD
    };
    c.pad_bottom = GROUP_PAD;
    c.min_w = (label.width + 2. * GROUP_PAD - 12.).max(MIN_WIDTH);
    let view = View {
        label,
        w: 0.,
        h: 0.,
        head_h: 0.,
        rows: Vec::new(),
        cols: Vec::new(),
        below: false,
    };
    (view, c)
}

fn draw_group(c: &CNode, view: &View, crossings: &HashMap<i64, Vec<f64>>, out: &mut Vec<Item>) {
    out.push(rect(
        c.x - c.w / 2.,
        c.y - c.h / 2.,
        c.w,
        c.h,
        RADIUS,
        Some(Paint {
            role: Role::SurfaceAlt,
            alpha: 0.5,
        }),
        HAIRLINE,
    ));
    let x = crate::flowchart::title_x(c, view.label.width, crossings);
    let y = c.y - c.h / 2. + 8. + view.label.height / 2.;
    out.extend(crate::flowchart::text_items(&view.label, x, y, Role::Muted));
}

const HAIRLINE: Option<Stroke> = Some(Stroke {
    role: Role::Border,
    width: 1.,
    dash: None,
});

fn rect(
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    radius: f64,
    fill: Option<Paint>,
    stroke: Option<Stroke>,
) -> Item {
    Item::Rect {
        x: f32_of(x),
        y: f32_of(y),
        w: f32_of(w),
        h: f32_of(h),
        radius: f32_of(radius),
        fill,
        stroke,
    }
}

/// A label's lines starting at `x`, the first line's middle at `y`.
fn text_left(label: &Label, x: f64, y: f64, role: Role, out: &mut Vec<Item>) {
    let Some(font) = label.font else { return };
    let lh = f64::from(font.line_height());
    for (i, line) in label.lines.iter().enumerate() {
        #[allow(clippy::cast_precision_loss)] // cells have few lines
        let p = pt(x, y + lh * i as f64);
        out.push(Item::Text {
            x: p.x,
            y: p.y,
            text: line.clone(),
            font,
            role,
            anchor: Anchor::Start,
        });
    }
}

fn draw_entity(c: &CNode, view: &View, out: &mut Vec<Item>) {
    let (w, h) = (view.w, view.h);
    let (x0, y0) = (c.x - w / 2., c.y - h / 2.);
    let surface = Some(Paint::solid(Role::Surface));
    if view.rows.is_empty() {
        out.push(rect(x0, y0, w, h, RADIUS, surface, HAIRLINE));
        out.extend(crate::flowchart::text_items(
            &view.label,
            c.x,
            c.y,
            Role::Text,
        ));
        return;
    }
    out.push(rect(x0, y0, w, h, RADIUS, surface, HAIRLINE));
    let canvas = Some(Paint::solid(Role::Canvas));
    let row_line = round(f64::from(ROW.size) * 1.5);
    let mut y = y0 + view.head_h;
    let mut cells = Vec::new();
    for (r, row) in view.rows.iter().enumerate() {
        if r % 2 == 0 {
            if r == view.rows.len() - 1 {
                // the last row follows the box's rounded bottom corners.
                out.push(rect(x0, y, w, row.h, RADIUS, canvas, None));
                out.push(rect(x0, y, w, row.h / 2., 0., canvas, None));
            } else {
                out.push(rect(x0, y, w, row.h, 0., canvas, None));
            }
        }
        let mid = y + ROW_PAD / 2. + row_line / 2.;
        let [kind, name, keys, comment] = &row.cells;
        text_left(kind, x0 + view.cols[0], mid, Role::Muted, &mut cells);
        text_left(name, x0 + view.cols[1], mid, Role::Text, &mut cells);
        text_left(keys, x0 + view.cols[2], mid, Role::Muted, &mut cells);
        text_left(comment, x0 + view.cols[3], mid, Role::Muted, &mut cells);
        y += row.h;
    }
    let divider = y0 + view.head_h;
    out.push(Item::Path {
        segs: vec![Seg::Move(pt(x0, divider)), Seg::Line(pt(x0 + w, divider))],
        fill: None,
        stroke: HAIRLINE,
    });
    out.push(rect(x0, y0, w, h, RADIUS, None, HAIRLINE));
    out.extend(crate::flowchart::text_items(
        &view.label,
        c.x,
        y0 + view.head_h / 2.,
        Role::Text,
    ));
    out.extend(cells);
}

/// Draws a crow's foot over the end of a line that meets a box at
/// `(x, y)` travelling along `(dx, dy)`.
fn marker(card: Cardinality, x: f64, y: f64, dx: f64, dy: f64, out: &mut Vec<Item>) {
    const BAR: f64 = 5.;
    const FOOT: f64 = 6.;
    const FOOT_LENGTH: f64 = 10.;
    const RING: f64 = 3.5;
    let at = |back: f64, side: f64| pt(x - dx * back - dy * side, y - dy * back + dx * side);
    let bar = |back: f64| [Seg::Move(at(back, -BAR)), Seg::Line(at(back, BAR))];
    let foot = [
        Seg::Move(at(0., -FOOT)),
        Seg::Line(at(FOOT_LENGTH, 0.)),
        Seg::Line(at(0., FOOT)),
    ];
    let line = |segs: Vec<Seg>| Item::Path {
        segs,
        fill: None,
        stroke: Some(Stroke::solid(Role::Line, 1.)),
    };
    let ring = |back: f64| Item::Path {
        segs: circle(x - dx * back, y - dy * back, RING),
        fill: Some(Paint::solid(Role::Canvas)),
        stroke: Some(Stroke::solid(Role::Line, 1.)),
    };
    match card {
        Cardinality::OnlyOne => out.push(line([bar(6.), bar(10.)].concat())),
        Cardinality::ZeroOrOne => {
            out.push(line(bar(6.).to_vec()));
            out.push(ring(13.5));
        }
        Cardinality::OneOrMore => out.push(line(
            [foot.to_vec(), bar(FOOT_LENGTH + 3.5).to_vec()].concat(),
        )),
        Cardinality::ZeroOrMore => {
            out.push(line(foot.to_vec()));
            out.push(ring(FOOT_LENGTH + RING + 0.5));
        }
        Cardinality::MdParent => out.push(Item::Path {
            segs: vec![
                Seg::Move(at(0., 0.)),
                Seg::Line(at(6., 4.)),
                Seg::Line(at(12., 0.)),
                Seg::Line(at(6., -4.)),
                Seg::Close,
            ],
            fill: Some(Paint::solid(Role::Canvas)),
            stroke: Some(Stroke::solid(Role::Line, 1.)),
        }),
    }
}

/// Leaves out the points of a route along a straight run.
fn straighten(route: &[RoutePoint]) -> Vec<RoutePoint> {
    let mut out = vec![route[0]];
    for k in 1..route.len() {
        let prev = out[out.len() - 1];
        let flat_x = k + 1 < route.len()
            && (prev.x - route[k].x).abs() < 0.01
            && (route[k].x - route[k + 1].x).abs() < 0.01;
        let flat_y = k + 1 < route.len()
            && (prev.y - route[k].y).abs() < 0.01
            && (route[k].y - route[k + 1].y).abs() < 0.01;
        if flat_x || flat_y {
            continue;
        }
        out.push(route[k]);
    }
    out
}

/// An end of an edge on a side: the edge, which point, and where along
/// the side its line heads.
type End = (usize, usize, f64);

/// Spaces the ends that meet one side of a box along it, in the order
/// they fan out, so that their markers do not cover each other.
fn spread_ends(cedges: &mut [CEdge], cnodes: &[CNode], views: &[View]) {
    // per node side: (edge, which end, toward).
    let mut sides: HashMap<(usize, usize), Vec<End>> = HashMap::new();
    let mut order: Vec<(usize, usize)> = Vec::new();
    for (e, ce) in cedges.iter().enumerate() {
        let n = ce.route.len();
        if ce.src == ce.dst || n < 2 {
            continue;
        }
        for (node, at, next) in [(ce.src, 0, 1), (ce.dst, n - 1, n - 2)] {
            let c = &cnodes[node];
            let (dx, dy) = (ce.route[at].x - c.x, ce.route[at].y - c.y);
            let side = if (dy.abs() - c.h / 2.).abs() < 0.5 {
                if dy < 0. { 0 } else { 2 }
            } else if (dx.abs() - c.w / 2.).abs() < 0.5 {
                if dx < 0. { 3 } else { 1 }
            } else {
                continue;
            };
            let toward = if side & 1 == 1 {
                ce.route[next].y
            } else {
                ce.route[next].x
            };
            let list = sides.entry((node, side)).or_default();
            if list.is_empty() {
                order.push((node, side));
            }
            list.push((e, at, toward));
        }
    }
    for key in order {
        let mut ends = sides.remove(&key).unwrap_or_default();
        if ends.len() < 2 {
            continue;
        }
        let (node, side) = key;
        let vertical = side & 1 == 1;
        let (bw, bh) = if cnodes[node].is_group {
            (cnodes[node].w, cnodes[node].h)
        } else {
            (views[node].w, views[node].h)
        };
        let length = if vertical { bh } else { bw };
        #[allow(clippy::cast_precision_loss)] // few ends meet a side
        let count = ends.len() as f64;
        let step = PORT_GAP
            .min((length - 2. * PORT_MARGIN) / (count - 1.))
            .max(0.);
        let center = if vertical {
            cnodes[node].y
        } else {
            cnodes[node].x
        };
        ends.sort_by(|a, b| a.2.total_cmp(&b.2));
        for (i, &(e, at, _)) in ends.iter().enumerate() {
            #[allow(clippy::cast_precision_loss)] // few ends meet a side
            let v = center + (i as f64 - (count - 1.) / 2.) * step;
            if vertical {
                cedges[e].route[at].y = v;
            } else {
                cedges[e].route[at].x = v;
            }
        }
    }
}

/// Moves a route end from the side of an entity's layout box, which is
/// larger when it has loops, onto its own side.
fn inset(p: &mut RoutePoint, view: &View, c: &CNode) {
    if c.is_group {
        return;
    }
    let (dx, dy) = (p.x - c.x, p.y - c.y);
    let sign = |v: f64| {
        if v > 0. {
            1.
        } else if v < 0. {
            -1.
        } else {
            0.
        }
    };
    if (c.w - view.w).abs() > f64::EPSILON && (dx.abs() - c.w / 2.).abs() < 0.5 {
        p.x -= sign(dx) * (c.w - view.w) / 2.;
    }
    if (c.h - view.h).abs() > f64::EPSILON && (dy.abs() - c.h / 2.).abs() < 0.5 {
        p.y -= sign(dy) * (c.h - view.h) / 2.;
    }
}

type Drawn = (Vec<Item>, Vec<Item>, Vec<Vec<Seg>>);

#[allow(clippy::too_many_arguments, clippy::too_many_lines)] // a port of one loop, kept whole
fn draw_edges(
    diagram: &Diagram,
    ends: &[(usize, usize)],
    cedges: &mut [CEdge],
    cnodes: &[CNode],
    views: &[View],
    loops: &[Vec<Loop>],
    loop_of: &[Option<usize>],
    labels: &[Label],
) -> Drawn {
    let mut edges = Vec::new();
    let mut label_items = Vec::new();
    let mut paths = Vec::new();
    for (i, r) in diagram.relationships.iter().enumerate() {
        let label = &labels[i];
        let node = ends[i].0;
        let segs = if let Some(k) = loop_of[i] {
            let l = &loops[node][k];
            let c = &cnodes[node];
            let view = &views[node];
            let spread = (l.band / 2. - 6.).clamp(1., 13.);
            let far = MARKER_LENGTH + LOOP * 0.75 + 6.;
            if view.below {
                let x = c.x + l.at;
                let y = c.y + view.h / 2.;
                let (turn, out) = (y + MARKER_LENGTH, y + MARKER_LENGTH + LOOP);
                marker(r.at_a, x - spread, y, 0., -1., &mut edges);
                marker(r.at_b, x + spread, y, 0., -1., &mut edges);
                cedges[i].label_x = x;
                cedges[i].label_y = y + far + label.height / 2.;
                vec![
                    Seg::Move(pt(x - spread, y)),
                    Seg::Line(pt(x - spread, turn)),
                    Seg::Cubic(
                        pt(x - spread, out),
                        pt(x + spread, out),
                        pt(x + spread, turn),
                    ),
                    Seg::Line(pt(x + spread, y)),
                ]
            } else {
                let x = c.x + view.w / 2.;
                let y = c.y + l.at;
                let (turn, out) = (x + MARKER_LENGTH, x + MARKER_LENGTH + LOOP);
                marker(r.at_a, x, y - spread, -1., 0., &mut edges);
                marker(r.at_b, x, y + spread, -1., 0., &mut edges);
                cedges[i].label_x = x + far + label.width / 2.;
                cedges[i].label_y = y;
                vec![
                    Seg::Move(pt(x, y - spread)),
                    Seg::Line(pt(turn, y - spread)),
                    Seg::Cubic(
                        pt(out, y - spread),
                        pt(out, y + spread),
                        pt(turn, y + spread),
                    ),
                    Seg::Line(pt(x, y + spread)),
                ]
            }
        } else {
            let ce = &cedges[i];
            if ce.route.len() < 2 {
                continue;
            }
            let mut route = straighten(&ce.route);
            if route.len() < 2 {
                continue;
            }
            let last = route.len() - 1;
            inset(&mut route[0], &views[ce.src], &cnodes[ce.src]);
            inset(&mut route[last], &views[ce.dst], &cnodes[ce.dst]);
            // a curve stops short of each box so that the marker sits on a
            // straight run of line.
            let dx = (route[last].x - route[0].x).abs();
            let dy = (route[last].y - route[0].y).abs();
            let direct =
                route.len() == 2 && (dx < 0.01 || dy < 0.01 || dx.hypot(dy) <= 3. * MARKER_LENGTH);
            let stub = if direct { 0. } else { MARKER_LENGTH };
            let path = route::route_path(&route, stub, stub, None, None);
            let (sx, sy, sdx, sdy) = path.start;
            let (ex, ey, edx, edy) = path.end;
            marker(r.at_a, sx, sy, sdx, sdy, &mut edges);
            marker(r.at_b, ex, ey, edx, edy, &mut edges);
            if stub > 0. {
                let mut segs = vec![Seg::Move(pt(sx, sy))];
                segs.extend(path.segs.iter().map(|s| match *s {
                    Seg::Move(p) => Seg::Line(p),
                    other => other,
                }));
                segs.push(Seg::Line(pt(ex, ey)));
                segs
            } else {
                path.segs
            }
        };
        // the line goes under its markers.
        edges.insert(
            edges.len().saturating_sub(marker_items(r)),
            Item::Path {
                segs: segs.clone(),
                fill: None,
                stroke: Some(Stroke {
                    role: Role::Line,
                    width: 1.,
                    dash: (!r.identifying).then_some((4., 3.)),
                }),
            },
        );
        paths.push(segs);
        if label.width > 0. {
            let (x, y) = (cedges[i].label_x, cedges[i].label_y);
            let w = label.width + 8.;
            label_items.push(rect(
                x - w / 2.,
                y - label.height / 2.,
                w,
                label.height,
                3.,
                Some(Paint::solid(Role::Canvas)),
                None,
            ));
            label_items.extend(crate::flowchart::text_items(label, x, y, Role::Text));
        }
    }
    (edges, label_items, paths)
}

/// How many items a relationship's two markers draw.
fn marker_items(r: &parse::Relationship) -> usize {
    let count = |c: Cardinality| match c {
        Cardinality::ZeroOrOne | Cardinality::ZeroOrMore => 2,
        _ => 1,
    };
    count(r.at_a) + count(r.at_b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::FixedWidth;
    use crate::source::prepare;

    #[test]
    fn draws_entities_as_tables() {
        let d = parse(
            &prepare("erDiagram\n  CAR ||--o{ NAMED-DRIVER : allows\n  CAR {\n    string registrationNumber PK\n    string make\n  }\n")
                .expect("prepares"),
        )
        .expect("parses");
        let laid = layout(&d, &FixedWidth(0.6));
        let texts: Vec<_> = laid.scene.texts().collect();
        for t in [
            "CAR",
            "NAMED-DRIVER",
            "registrationNumber",
            "PK",
            "make",
            "allows",
        ] {
            assert!(texts.contains(&t), "{t} is drawn");
        }
        assert_eq!(laid.paths.len(), 1);
        assert_eq!(cell_text("List~int~"), "List&lt;int&gt;");
    }
}
