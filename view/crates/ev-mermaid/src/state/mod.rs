//! State diagrams: states, transitions, composites with a header band,
//! regions, start and end dots, choices, forks and joins, and notes, laid
//! out with the compound layout that flowcharts use.
//!
//! The sizes, spacing, and drawing are ported from Pele's
//! `src/diagrams/state/render.ts` (MIT, see NOTICE).

#![allow(
    clippy::many_single_char_names,
    clippy::similar_names,
    clippy::needless_range_loop
)] // a port of index-heavy code; geometry reads best short

mod graph;
mod parse;

use std::collections::HashMap;

pub use graph::{Graph, Node, Shape};
pub use parse::Diagram;

use crate::flowchart::text_items;
use crate::label::{self, Label};
use crate::layout::compound::{self, CEdge, CNode, Dir, RoutePoint};
use crate::layout::layered::Options;
use crate::route::{self, EdgePath, Marker, SideReach};
use crate::scene::{Font, Item, Measure, Paint, Role, Scene, Seg, Stroke, Weight, pt};
use crate::source::Line;
use crate::{Error, f32_of};

pub const FONT: Font = Font::sans(14., Weight::Regular);
pub const SMALL: Font = Font::sans(12., Weight::Regular);
const NODE_SEP: f64 = 40.;
const EDGE_SEP: f64 = 16.;
const RANK_SEP: f64 = 44.;
const GROUP_PAD: f64 = 16.;
const REGION_PAD: f64 = 10.;
const PAD_X: f64 = 16.;
const PAD_Y: f64 = 10.;
const LOOP: f64 = 26.;
const FOLD: f64 = 8.;
const NOTE_WRAP: f64 = 320.;
const CORNER: f64 = 10.;
const BAR: f64 = 8.;
const WRAP: f64 = 200.;
const PAD: f64 = 8.;
const NONE: usize = usize::MAX;

pub fn parse(lines: &[Line]) -> Result<Diagram, Error> {
    let mut diagram = parse::parse(lines)?;
    graph::translate(&mut diagram);
    // building the graph finds the errors that only show once states merge.
    graph::build(&diagram)?;
    Ok(diagram)
}

/// Lays out and draws a parsed state diagram.
pub fn draw(diagram: &Diagram, measure: &dyn Measure) -> Scene {
    layout(diagram, measure).scene
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum K {
    State,
    Described,
    Start,
    End,
    Choice,
    Fork,
    Join,
    Note,
    Composite,
    Region,
    Hidden,
}

fn kind_of(node: &Node) -> K {
    if node.is_group {
        return if node.shape == Shape::Divider {
            K::Region
        } else {
            K::Composite
        };
    }
    match node.shape {
        Shape::RectWithTitle => K::Described,
        Shape::Start => K::Start,
        Shape::End => K::End,
        Shape::Choice => K::Choice,
        Shape::Fork => K::Fork,
        Shape::Join => K::Join,
        Shape::Note => K::Note,
        Shape::Divider => K::Hidden,
        _ => K::State,
    }
}

struct View {
    /// None for the unseen helpers the layout needs.
    node: Option<usize>,
    kind: K,
    label: Label,
    lines: Vec<Label>,
    w: f64,
    h: f64,
    title_h: f64,
}

fn dir(name: Option<&str>) -> Dir {
    match name {
        Some("BT") => Dir::BottomTop,
        Some("LR") => Dir::LeftRight,
        Some("RL") => Dir::RightLeft,
        _ => Dir::TopBottom,
    }
}

fn group(d: Dir, pad_x: f64, pad_top: f64, pad_bottom: f64) -> CNode {
    let mut c = CNode::new(0., 0.);
    c.is_group = true;
    c.dir = Some(d);
    c.pad_x = pad_x;
    c.pad_top = pad_top;
    c.pad_bottom = pad_bottom;
    c
}

fn text(raw: &str, font: Font, measure: &dyn Measure, wrap: f64) -> Label {
    label::layout(raw, font, measure, wrap)
}

/// Where each node of a state diagram went, for tests to compare with
/// Pele, and the scene drawn from it.
pub struct Laid {
    pub scene: Scene,
    /// Each drawn node's id, center, and drawn size; composites give their
    /// box.
    pub nodes: Vec<(String, f64, f64, f64, f64)>,
    /// Each drawn edge's path.
    pub paths: Vec<Vec<Seg>>,
}

struct Ctx<'a> {
    graph: &'a Graph,
    measure: &'a dyn Measure,
    root: Dir,
    views: Vec<View>,
    cnodes: Vec<CNode>,
    /// Each state's parent composite, as a view index.
    logical: Vec<usize>,
    owners: Vec<usize>,
    appear: Vec<f64>,
}

impl Ctx<'_> {
    fn node(&self, i: usize) -> Option<&Node> {
        self.views[i].node.map(|n| &self.graph.nodes[n])
    }

    /// As in Mermaid, a composite that sets no direction runs top to
    /// bottom whatever surrounds it.
    fn inner_dir(&self, composite: usize) -> Dir {
        dir(self.node(composite).and_then(|n| n.dir.as_deref()))
    }

    /// Whether the flow around a state runs down (or up).
    fn across(&self, i: usize) -> bool {
        let d = if self.logical[i] == NONE {
            self.root
        } else {
            self.inner_dir(self.logical[i])
        };
        d.vertical()
    }

    fn add(&mut self, node: Option<usize>, kind: K, c: Option<CNode>) -> usize {
        self.views.push(View {
            node,
            kind,
            label: Label::default(),
            lines: Vec::new(),
            w: 0.,
            h: 0.,
            title_h: 0.,
        });
        if let Some(c) = c {
            self.cnodes.push(c);
        }
        self.views.len() - 1
    }
}

/// Lays out a parsed state diagram.
#[allow(clippy::too_many_lines)] // a port of one function, kept whole to compare
pub fn layout(diagram: &Diagram, measure: &dyn Measure) -> Laid {
    let graph = graph::build(diagram).unwrap_or_default();
    let mut cx = Ctx {
        graph: &graph,
        measure,
        root: dir(Some(diagram.direction())),
        views: Vec::new(),
        cnodes: Vec::new(),
        logical: Vec::new(),
        owners: Vec::new(),
        appear: Vec::new(),
    };
    let mut index: HashMap<&str, usize> = HashMap::new();
    for (n, node) in graph.nodes.iter().enumerate() {
        if node.shape == Shape::NoteGroup {
            continue;
        }
        let i = cx.add(Some(n), kind_of(node), None);
        index.insert(node.id.as_str(), i);
    }
    let states = cx.views.len();
    cx.logical = (0..states)
        .map(|i| {
            let parent = cx.node(i).and_then(|n| n.parent.as_deref());
            match parent.and_then(|p| index.get(p)) {
                Some(&p) if p != i && cx.node(p).is_some_and(|n| n.is_group) => p,
                _ => NONE,
            }
        })
        .collect();
    break_rings(&mut cx.logical);
    cx.owners = vec![NONE; states];
    for i in 0..states {
        let owner = cx
            .node(i)
            .and_then(|n| n.note_for.as_deref())
            .and_then(|id| index.get(id));
        if let Some(&owner) = owner {
            cx.owners[i] = owner;
            cx.logical[i] = cx.logical[owner];
        }
    }

    let mut degree = vec![0i32; states];
    let mut noted = vec![false; states];
    cx.appear = vec![f64::INFINITY; states];
    let mut appeared = 0.;
    let mut counts = vec![0i32; 2 * states];
    for edge in &graph.edges {
        let (Some(&src), Some(&dst)) =
            (index.get(edge.start.as_str()), index.get(edge.end.as_str()))
        else {
            continue;
        };
        if edge.dashed {
            noted[if cx.views[src].kind == K::Note {
                dst
            } else {
                src
            }] = true;
            continue;
        }
        counts[2 * src] += 1;
        degree[src] = degree[src].max(counts[2 * src]);
        counts[2 * dst + 1] += 1;
        degree[dst] = degree[dst].max(counts[2 * dst + 1]);
        for v in [src, dst] {
            if cx.appear[v] == f64::INFINITY {
                cx.appear[v] = appeared;
                appeared += 1.;
            }
        }
    }

    for i in 0..states {
        let c = size_state(&mut cx, i, degree[i]);
        cx.cnodes.push(c);
    }

    let (cedges, edge_labels, drawn, anchors, loops) = edges(&mut cx, &index);
    group_asides(&mut cx, &noted, &loops);
    number(&mut cx);

    let mut cedges = cedges;
    let options = Options {
        node_sep: NODE_SEP,
        edge_sep: EDGE_SEP,
        rank_sep: RANK_SEP,
        port_sep: 20.,
        head_room: Marker::Arrow.trim(),
        ..Options::default()
    };
    let root = cx.root;
    let size = compound::layout(&mut cx.cnodes, &mut cedges, root, &options);
    let width = (size.width + 2. * PAD).ceil();
    let height = (size.height + 2. * PAD).ceil();
    let mut out = Out::default();
    draw_nodes(&cx, &cedges, width, height, &mut out);
    let paths = draw_edges(
        &cx,
        &mut cedges,
        &edge_labels,
        &drawn,
        &anchors,
        &loops,
        &mut out,
    );
    let nodes = (0..states)
        .filter_map(|i| {
            let node = cx.node(i)?;
            if cx.views[i].kind >= K::Region {
                return None;
            }
            let c = &cx.cnodes[i];
            let (w, h) = if cx.views[i].kind == K::Composite {
                (c.w, c.h)
            } else {
                (cx.views[i].w, cx.views[i].h)
            };
            Some((node.id.clone(), c.x + PAD, c.y + PAD, w, h))
        })
        .collect();
    let items = out
        .clusters
        .into_iter()
        .chain(out.dividers)
        .chain(out.edges)
        .chain(out.labels)
        .chain(out.nodes)
        .chain(out.notes)
        .collect();
    Laid {
        scene: Scene {
            width: f32_of(width),
            height: f32_of(height),
            items,
        },
        nodes,
        paths,
    }
}

/// Composites redeclared inside each other form a ring with no way in
/// from the root; one member of each ring moves to the root.
fn break_rings(logical: &mut [usize]) {
    let n = logical.len();
    let mut kids: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut queue = Vec::new();
    let mut placed = vec![false; n];
    for i in 0..n {
        if logical[i] == NONE {
            placed[i] = true;
            queue.push(i);
        } else {
            kids[logical[i]].push(i);
        }
    }
    let mut done = 0;
    let settle = |queue: &mut Vec<usize>, placed: &mut Vec<bool>, done: &mut usize| {
        while *done < queue.len() {
            for &kid in &kids[queue[*done]] {
                if !placed[kid] {
                    placed[kid] = true;
                    queue.push(kid);
                }
            }
            *done += 1;
        }
    };
    settle(&mut queue, &mut placed, &mut done);
    let mut seen = vec![NONE; n];
    for i in 0..n {
        if placed[i] {
            continue;
        }
        let mut ring = i;
        while seen[ring] != i {
            seen[ring] = i;
            ring = logical[ring];
        }
        logical[ring] = NONE;
        placed[ring] = true;
        queue.push(ring);
        settle(&mut queue, &mut placed, &mut done);
    }
}

/// Sizes state `i` and makes its layout node.
fn size_state(cx: &mut Ctx<'_>, i: usize, degree: i32) -> CNode {
    let node = cx
        .node(i)
        .cloned()
        .unwrap_or_else(|| unreachable!("a state has a node"));
    let across = cx.across(i);
    let inner = cx.inner_dir(i);
    let measure = cx.measure;
    let view = &mut cx.views[i];
    let mut c = None;
    match view.kind {
        K::Composite => {
            view.label = text(&node.label, FONT, measure, 4000.);
            view.title_h = if view.label.height > 0. {
                view.label.height + 12.
            } else {
                0.
            };
            let mut g = group(inner, GROUP_PAD, view.title_h + GROUP_PAD, GROUP_PAD);
            g.min_w = view.label.width + 2. * GROUP_PAD;
            c = Some(g);
        }
        K::Region => c = Some(group(inner, REGION_PAD, REGION_PAD, REGION_PAD)),
        K::Start => (view.w, view.h) = (14., 14.),
        K::End => (view.w, view.h) = (18., 18.),
        K::Choice => (view.w, view.h) = (30., 30.),
        K::Fork | K::Join => {
            let length = (40. * f64::from(degree) + 16.).clamp(72., 320.);
            (view.w, view.h) = if across { (length, BAR) } else { (BAR, length) };
        }
        K::Hidden => {}
        K::Note => {
            view.label = text(&node.label, SMALL, measure, WRAP.max(NOTE_WRAP));
            view.w = view.label.width + 24.;
            view.h = view.label.height + 16.;
        }
        K::State | K::Described => {
            view.label = text(&node.label, FONT, measure, WRAP);
            let mut width = view.label.width;
            let mut height = view.label.height + 2. * PAD_Y;
            if view.kind == K::Described {
                height += 14.;
                for line in &node.description {
                    let l = text(
                        if line.is_empty() { " " } else { line },
                        SMALL,
                        measure,
                        WRAP,
                    );
                    width = width.max(l.width);
                    height += l.height;
                    view.lines.push(l);
                }
            }
            view.w = (width + 2. * PAD_X).max(56.);
            view.h = height;
        }
    }
    let mut c = c.unwrap_or_else(|| CNode::new(view.w, view.h));
    // transitions on one side of a state's box spread along it, clear of
    // its corners.
    if matches!(view.kind, K::State | K::Described) {
        c.span = (if across { view.w } else { view.h }) - 24.;
    }
    c
}

/// How many loops each state makes, their widest label, and their
/// labels' height.
#[derive(Default)]
struct Loops {
    count: Vec<i32>,
    width: Vec<f64>,
    height: Vec<f64>,
}

type Edges = (
    Vec<CEdge>,
    Vec<Label>,
    Vec<usize>,
    HashMap<usize, usize>,
    Loops,
);

/// The layout's edges. A transition between a composite and a state
/// inside it runs between that state and a point just inside the
/// composite, and is drawn on to the composite's border.
fn edges(cx: &mut Ctx<'_>, index: &HashMap<&str, usize>) -> Edges {
    let states = cx.owners.len();
    let mut loops = Loops {
        count: vec![0; states],
        width: vec![0.; states],
        height: vec![0.; states],
    };
    let mut cedges = Vec::new();
    let mut labels = Vec::new();
    let mut drawn = Vec::new();
    let mut anchors = HashMap::new();
    let encloses = |cx: &Ctx<'_>, composite: usize, item: usize| {
        if !cx.cnodes[composite].is_group {
            return false;
        }
        let mut p = cx.logical[item];
        while p != NONE {
            if p == composite {
                return true;
            }
            p = cx.logical[p];
        }
        false
    };
    for (e, edge) in cx.graph.edges.iter().enumerate() {
        let (Some(&src0), Some(&dst0)) =
            (index.get(edge.start.as_str()), index.get(edge.end.as_str()))
        else {
            continue;
        };
        let (mut src, mut dst) = (src0, dst0);
        let label = text(&edge.label, SMALL, cx.measure, WRAP);
        let label_w = if label.width > 0. {
            label.width + 12.
        } else {
            0.
        };
        if src == dst {
            loops.count[src] += 1;
            loops.width[src] = loops.width[src].max(label_w);
            loops.height[src] += label.height;
        } else if encloses(cx, src, dst) {
            anchors.insert(cedges.len(), src);
            cx.appear.push(-1.);
            src = cx.add(None, K::Hidden, Some(anchor(src)));
        } else if encloses(cx, dst, src) {
            anchors.insert(cedges.len(), dst);
            cx.appear.push(f64::INFINITY);
            dst = cx.add(None, K::Hidden, Some(anchor(dst)));
        }
        drawn.push(e);
        let mut c = CEdge::new(src, dst);
        c.label_w = label_w;
        c.label_h = if label.height > 0. {
            label.height + 4.
        } else {
            0.
        };
        cedges.push(c);
        labels.push(label);
    }
    (cedges, labels, drawn, anchors, loops)
}

fn anchor(composite: usize) -> CNode {
    let mut c = CNode::new(0., 0.);
    c.parent = Some(composite);
    c
}

/// A state with notes, or a composite with loops, sits in an unseen group
/// of its own: the notes go beside the state, across the flow.
fn group_asides(cx: &mut Ctx<'_>, noted: &[bool], loops: &Loops) {
    let states = cx.owners.len();
    let parent_of = |p: usize| (p != NONE).then_some(p);
    for i in 0..states {
        if cx.owners[i] != NONE {
            continue;
        }
        let across = cx.across(i);
        let mut room = 0.;
        if loops.count[i] > 0 {
            let reach = LOOP + f64::from(loops.count[i] - 1) * 8.;
            room = if across {
                reach + loops.width[i]
            } else {
                reach * 0.75 + 4. + loops.height[i]
            };
            let item = &mut cx.cnodes[i];
            if !item.is_group {
                if across {
                    item.w += 2. * room;
                    item.h = item.h.max(loops.height[i]);
                } else {
                    item.h += 2. * room;
                    item.w = item.w.max(loops.width[i]);
                }
                room = 0.;
            }
        }
        if !noted[i] && room == 0. {
            cx.cnodes[i].parent = parent_of(cx.logical[i]);
            continue;
        }
        let mut c = if across {
            group(Dir::LeftRight, room, 0., 0.)
        } else {
            group(Dir::TopBottom, 0., room, room)
        };
        c.parent = parent_of(cx.logical[i]);
        let appear = cx.appear[i];
        cx.appear.push(appear);
        let g = cx.add(None, K::Hidden, Some(c));
        cx.cnodes[i].parent = Some(g);
    }
    for i in 0..states {
        if cx.owners[i] != NONE {
            cx.cnodes[i].parent = cx.cnodes[cx.owners[i]].parent;
        }
    }
}

/// Numbers the tree so that, at every level, initial states come first
/// and the rest follow in the order transitions introduce them.
fn number(cx: &mut Ctx<'_>) {
    let n = cx.cnodes.len();
    let mut members: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut top = Vec::new();
    for i in 0..n {
        match cx.cnodes[i].parent {
            Some(p) => members[p].push(i),
            None => top.push(i),
        }
    }
    let initial = |i: usize| u8::from(cx.views[i].kind != K::Start);
    let appear = &cx.appear;
    let by_flow = |a: &usize, b: &usize| {
        initial(*a)
            .cmp(&initial(*b))
            .then(
                appear[*a]
                    .partial_cmp(&appear[*b])
                    .unwrap_or(std::cmp::Ordering::Equal),
            )
            .then(a.cmp(b))
    };
    top.sort_by(by_flow);
    let mut pending: Vec<usize> = top.into_iter().rev().collect();
    let mut seq = 0;
    let mut seqs = vec![0; n];
    while let Some(i) = pending.pop() {
        seqs[i] = seq;
        seq += 1;
        let mut inside = std::mem::take(&mut members[i]);
        inside.sort_by(by_flow);
        pending.extend(inside.into_iter().rev());
    }
    for (c, s) in cx.cnodes.iter_mut().zip(seqs) {
        c.seq = s;
    }
}

#[derive(Default)]
struct Out {
    clusters: Vec<Item>,
    dividers: Vec<Item>,
    edges: Vec<Item>,
    labels: Vec<Item>,
    nodes: Vec<Item>,
    notes: Vec<Item>,
}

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

const HAIRLINE: Option<Stroke> = Some(Stroke {
    role: Role::Border,
    width: 1.,
    dash: None,
});

const DASHED: Option<Stroke> = Some(Stroke {
    role: Role::Border,
    width: 1.,
    dash: Some((4., 4.)),
});

fn line(x0: f64, y0: f64, x1: f64, y1: f64, stroke: Option<Stroke>) -> Item {
    Item::Path {
        segs: vec![Seg::Move(pt(x0, y0)), Seg::Line(pt(x1, y1))],
        fill: None,
        stroke,
    }
}

/// Route points by rounded y, to find the edges that cross a composite's
/// title bar.
fn crossings(cedges: &[CEdge]) -> HashMap<i64, Vec<f64>> {
    let mut out: HashMap<i64, Vec<f64>> = HashMap::new();
    for e in cedges {
        let n = e.route.len();
        for p in e.route.iter().take(n.saturating_sub(1)).skip(1) {
            #[allow(clippy::cast_possible_truncation)] // diagram coordinates are small
            out.entry(p.y.round() as i64).or_default().push(p.x);
        }
    }
    out
}

/// Where a composite's title sits in its bar so that edges entering from
/// above do not cross it.
fn title_x(c: &CNode, width: f64, crossings: &HashMap<i64, Vec<f64>>) -> f64 {
    #[allow(clippy::cast_possible_truncation)] // diagram coordinates are small
    let Some(xs) = crossings.get(&((c.y - c.h / 2.).round() as i64)) else {
        return c.x;
    };
    if width == 0. {
        return c.x;
    }
    let left = c.x - c.w / 2.;
    let half = width / 2.;
    let mut best = c.x;
    let mut best_gap = -1.;
    for x in [c.x, left + GROUP_PAD + half, left + c.w - GROUP_PAD - half] {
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

/// Draws the dashed lines between the regions among `items`.
fn divide(cx: &Ctx<'_>, items: &[usize], bounds: (f64, f64, f64, f64), out: &mut Out) {
    let (left, top, right, bottom) = bounds;
    let regions: Vec<usize> = items
        .iter()
        .copied()
        .filter(|&i| cx.views[i].kind == K::Region)
        .collect();
    if regions.len() < 2 {
        return;
    }
    let c = &cx.cnodes;
    let lo = |i: usize, x: bool| {
        if x {
            c[i].x - c[i].w / 2.
        } else {
            c[i].y - c[i].h / 2.
        }
    };
    let hi = |i: usize, x: bool| {
        if x {
            c[i].x + c[i].w / 2.
        } else {
            c[i].y + c[i].h / 2.
        }
    };
    for x in [true, false] {
        let mut sorted = regions.clone();
        sorted.sort_by(|&a, &b| lo(a, x).total_cmp(&lo(b, x)).then(a.cmp(&b)));
        let apart = sorted.windows(2).all(|w| hi(w[0], x) <= lo(w[1], x) + 0.5);
        if !apart {
            continue;
        }
        for w in sorted.windows(2) {
            let at = f64::midpoint(hi(w[0], x), lo(w[1], x)) + PAD;
            out.dividers.push(if x {
                line(at, top, at, bottom, DASHED)
            } else {
                line(left, at, right, at, DASHED)
            });
        }
        return;
    }
    // regions neither side by side nor in a stack each get an outline.
    for &i in &regions {
        let r = &c[i];
        out.dividers.push(rect(
            r.x - r.w / 2. + PAD,
            r.y - r.h / 2. + PAD,
            r.w,
            r.h,
            CORNER,
            None,
            DASHED,
        ));
    }
}

fn children_and_order(cx: &Ctx<'_>) -> (Vec<Vec<usize>>, Vec<usize>, Vec<usize>) {
    let n = cx.cnodes.len();
    let mut children = vec![Vec::new(); n];
    let mut order = Vec::new();
    for i in 0..n {
        match cx.cnodes[i].parent {
            Some(p) => children[p].push(i),
            None => order.push(i),
        }
    }
    let roots = order.clone();
    let mut q = 0;
    while q < order.len() {
        let kids = children[order[q]].clone();
        order.extend(kids);
        q += 1;
    }
    (children, order, roots)
}

fn draw_nodes(cx: &Ctx<'_>, cedges: &[CEdge], width: f64, height: f64, out: &mut Out) {
    let crossings = crossings(cedges);
    let (children, order, roots) = children_and_order(cx);
    divide(
        cx,
        &roots,
        (PAD / 2., PAD / 2., width - PAD / 2., height - PAD / 2.),
        out,
    );
    for &i in &order {
        let view = &cx.views[i];
        if cx.node(i).is_none() || view.kind >= K::Region {
            continue;
        }
        let c = &cx.cnodes[i];
        let (x, y, w, h) = (c.x + PAD, c.y + PAD, view.w, view.h);
        match view.kind {
            K::Composite => {
                let (left, top) = (x - c.w / 2., y - c.h / 2.);
                out.clusters.push(rect(
                    left,
                    top,
                    c.w,
                    c.h,
                    CORNER,
                    Some(Paint {
                        role: Role::SurfaceAlt,
                        alpha: 0.5,
                    }),
                    HAIRLINE,
                ));
                if view.title_h > 0. {
                    out.clusters.push(line(
                        left,
                        top + view.title_h,
                        left + c.w,
                        top + view.title_h,
                        HAIRLINE,
                    ));
                    let tx = title_x(c, view.label.width, &crossings) + PAD;
                    out.clusters.extend(text_items(
                        &view.label,
                        tx,
                        top + view.title_h / 2.,
                        Role::Text,
                    ));
                }
                divide(
                    cx,
                    &children[i],
                    (left, top + view.title_h, left + c.w, top + c.h),
                    out,
                );
            }
            K::Start => out.nodes.push(Item::Path {
                segs: route::circle(x, y, 7.),
                fill: Some(Paint::solid(Role::Line)),
                stroke: None,
            }),
            K::End => {
                out.nodes.push(Item::Path {
                    segs: route::circle(x, y, 8.5),
                    fill: Some(Paint::solid(Role::Canvas)),
                    stroke: Some(Stroke::solid(Role::Line, 1.)),
                });
                out.nodes.push(Item::Path {
                    segs: route::circle(x, y, 5.),
                    fill: Some(Paint::solid(Role::Line)),
                    stroke: None,
                });
            }
            K::Choice => out.nodes.push(Item::Path {
                segs: vec![
                    Seg::Move(pt(x, y - h / 2.)),
                    Seg::Line(pt(x + w / 2., y)),
                    Seg::Line(pt(x, y + h / 2.)),
                    Seg::Line(pt(x - w / 2., y)),
                    Seg::Close,
                ],
                fill: Some(Paint::solid(Role::Surface)),
                stroke: HAIRLINE,
            }),
            K::Fork | K::Join => out.nodes.push(rect(
                x - w / 2.,
                y - h / 2.,
                w,
                h,
                2.,
                Some(Paint::solid(Role::Line)),
                None,
            )),
            K::Note => draw_note(view, x, y, out),
            _ => draw_state(view, x, y, out),
        }
    }
}

fn draw_note(view: &View, x: f64, y: f64, out: &mut Out) {
    let (r, b) = (view.w / 2., view.h / 2.);
    let fold = r - FOLD;
    let corner = FOLD - b;
    out.notes.push(Item::Path {
        segs: vec![
            Seg::Move(pt(x - r, y - b)),
            Seg::Line(pt(x + fold, y - b)),
            Seg::Line(pt(x + r, y + corner)),
            Seg::Line(pt(x + r, y + b)),
            Seg::Line(pt(x - r, y + b)),
            Seg::Close,
        ],
        fill: Some(Paint::solid(Role::Canvas)),
        stroke: HAIRLINE,
    });
    out.notes.push(Item::Path {
        segs: vec![
            Seg::Move(pt(x + fold, y - b)),
            Seg::Line(pt(x + fold, y + corner)),
            Seg::Line(pt(x + r, y + corner)),
        ],
        fill: None,
        stroke: HAIRLINE,
    });
    out.notes.extend(text_items(&view.label, x, y, Role::Muted));
}

fn draw_state(view: &View, x: f64, y: f64, out: &mut Out) {
    let (w, h) = (view.w, view.h);
    out.nodes.push(rect(
        x - w / 2.,
        y - h / 2.,
        w,
        h,
        CORNER.min(h / 2.),
        Some(Paint::solid(Role::Surface)),
        HAIRLINE,
    ));
    if view.kind == K::State {
        out.nodes.extend(text_items(&view.label, x, y, Role::Text));
        return;
    }
    let mut at = PAD_Y - h / 2. + view.label.height;
    out.nodes.push(line(
        x - w / 2.,
        y + at + 6.,
        x + w / 2.,
        y + at + 6.,
        HAIRLINE,
    ));
    out.nodes.extend(text_items(
        &view.label,
        x,
        y + at - view.label.height / 2.,
        Role::Text,
    ));
    at += 14.;
    for l in &view.lines {
        out.nodes
            .extend(text_items(l, x, y + at + l.height / 2., Role::Text));
        at += l.height;
    }
}

/// Moves a route end from the layout box onto the drawn shape, and spreads
/// the ends along a bar.
fn attach(cx: &Ctx<'_>, route: &mut [RoutePoint], at: usize, i: usize) {
    let c = &cx.cnodes[i];
    if c.is_group {
        return;
    }
    let view = &cx.views[i];
    let bar = matches!(view.kind, K::Fork | K::Join);
    let other = if at == 0 { 1 } else { at - 1 };
    for axis in [1, 0] {
        let (extent, drawn, breadth) = if axis == 1 {
            (c.h, view.h, view.w)
        } else {
            (c.w, view.w, view.h)
        };
        let center = (if axis == 1 { c.y } else { c.x }) + PAD;
        let cross = (if axis == 1 { c.x } else { c.y }) + PAD;
        let get = |p: &RoutePoint, a: usize| if a == 1 { p.y } else { p.x };
        let delta = get(&route[at], axis) - center;
        if ((delta.abs()) - extent / 2.).abs() >= 0.5 {
            continue;
        }
        let shift = delta.signum()
            * if delta == 0. {
                0.
            } else {
                (extent - drawn) / 2.
            };
        let moved = get(&route[at], axis) - shift;
        let spread = (bar && breadth > drawn).then(|| {
            get(&route[other], 1 - axis).clamp(cross - breadth / 2. + 6., cross + breadth / 2. - 6.)
        });
        let p = &mut route[at];
        if axis == 1 {
            p.y = moved;
            if let Some(s) = spread {
                p.x = s;
            }
        } else {
            p.x = moved;
            if let Some(s) = spread {
                p.y = s;
            }
        }
        return;
    }
}

/// A self transition, hung off a side the flow does not use: the right,
/// or below when the flow runs across. Returns the path and its label's
/// center.
fn loop_path(
    cx: &Ctx<'_>,
    src: usize,
    k: usize,
    label: (f64, f64),
    stacked: (f64, f64, i32),
) -> (EdgePath, (f64, f64)) {
    let a = &cx.cnodes[src];
    let view = &cx.views[src];
    let side = cx.across(src);
    let (w, h) = if a.is_group {
        (a.w, a.h)
    } else {
        (view.w, view.h)
    };
    #[allow(clippy::cast_precision_loss)] // a state has few loops
    let k = k as f64;
    let out = (if side { w } else { h }) / 2.;
    let spread = ((if side { h } else { w }) / 2. - 4.)
        .min(8. + k * 6.)
        .max(2.);
    let reach = LOOP + k * 8.;
    let len = reach.hypot(spread);
    let trim = Marker::Arrow.trim() / if len == 0. { 1. } else { len };
    let px = |dx: f64, dy: f64| a.x + PAD + if side { out + dx } else { -dy };
    let py = |dx: f64, dy: f64| a.y + PAD + if side { dy } else { out + dx };
    let at = |dx: f64, dy: f64| pt(px(dx, dy), py(dx, dy));
    let (edx, edy) = (
        px(-reach, -spread) - px(0., 0.),
        py(-reach, -spread) - py(0., 0.),
    );
    let elen = edx.hypot(edy);
    let elen = if elen == 0. { 1. } else { elen };
    let path = EdgePath {
        segs: vec![
            Seg::Move(at(0., -spread)),
            Seg::Cubic(
                at(reach, -2. * spread),
                at(reach, 2. * spread),
                at(reach * trim, spread + spread * trim),
            ),
        ],
        start: (0., 0., 0., 0.),
        end: (px(0., spread), py(0., spread), edx / elen, edy / elen),
    };
    let (text_above, text_height, count) = stacked;
    let furthest = LOOP + f64::from(count - 1) * 8.;
    let below = text_above + label.1 / 2.;
    let center = if side {
        (
            a.x + out + furthest + 4. + label.0 / 2.,
            a.y - text_height / 2. + below,
        )
    } else {
        (a.x, a.y + out + furthest * 0.75 + 4. + below)
    };
    (path, center)
}

#[allow(clippy::too_many_arguments)]
fn draw_edges(
    cx: &Ctx<'_>,
    cedges: &mut [CEdge],
    labels: &[Label],
    drawn: &[usize],
    anchors: &HashMap<usize, usize>,
    loops: &Loops,
    out: &mut Out,
) -> Vec<Vec<Seg>> {
    let side = |p: RoutePoint, c: &CNode| crate::shapes::end_side(p.x, p.y, c.x, c.y, c.w, c.h);
    let mut reach = SideReach::default();
    for (i, ce) in cedges.iter().enumerate() {
        if ce.src == ce.dst || ce.route.len() < 2 || cx.graph.edges[drawn[i]].dashed {
            continue;
        }
        let last = ce.route[ce.route.len() - 1];
        reach.add(ce.dst, side(last, &cx.cnodes[ce.dst]), Marker::Arrow);
    }
    let mut seen = vec![0usize; cx.owners.len()];
    let mut stacked = vec![0.; cx.owners.len()];
    let mut paths = Vec::new();
    for i in 0..cedges.len() {
        let note = cx.graph.edges[drawn[i]].dashed;
        let end = if note { Marker::None } else { Marker::Arrow };
        let label = &labels[i];
        let ce = &cedges[i];
        let path = if ce.src == ce.dst {
            let src = ce.src;
            let k = seen[src];
            seen[src] += 1;
            let above = stacked[src];
            stacked[src] += label.height;
            let (path, (lx, ly)) = loop_path(
                cx,
                src,
                k,
                (ce.label_w, label.height),
                (above, loops.height[src], loops.count[src]),
            );
            cedges[i].label_x = lx;
            cedges[i].label_y = ly;
            path
        } else if ce.route.len() >= 2 {
            edge_path(cx, ce, i, end, anchors, &reach)
        } else {
            continue;
        };
        let ce = &cedges[i];
        out.edges.push(Item::Path {
            segs: path.segs.clone(),
            fill: None,
            stroke: Some(if note {
                Stroke {
                    role: Role::Border,
                    width: 1.,
                    dash: Some((3., 4.)),
                }
            } else {
                Stroke::solid(Role::Line, 1.)
            }),
        });
        let (ex, ey, edx, edy) = path.end;
        out.edges.extend(end.draw(ex, ey, edx, edy, Role::Line));
        paths.push(path.segs);
        if label.width > 0. {
            let (x, y) = (ce.label_x + PAD, ce.label_y + PAD);
            let w = label.width + 8.;
            out.labels.push(rect(
                x - w / 2.,
                y - label.height / 2.,
                w,
                label.height,
                3.,
                Some(Paint::solid(Role::Canvas)),
                None,
            ));
            out.labels.extend(text_items(label, x, y, Role::Text));
        }
    }
    paths
}

/// A transition's path from its route; one that runs between a composite
/// and a state inside it is drawn on to the composite's border.
fn edge_path(
    cx: &Ctx<'_>,
    ce: &CEdge,
    i: usize,
    end: Marker,
    anchors: &HashMap<usize, usize>,
    reach: &SideReach,
) -> EdgePath {
    let side = |p: RoutePoint, c: &CNode| crate::shapes::end_side(p.x, p.y, c.x, c.y, c.w, c.h);
    let mut r = ce.route.clone();
    let last = r.len() - 1;
    let leaves = reach.of(ce.src, side(r[0], &cx.cnodes[ce.src]));
    let arrives = reach.of(ce.dst, side(r[last], &cx.cnodes[ce.dst]));
    for p in &mut r {
        p.x += PAD;
        p.y += PAD;
    }
    attach(cx, &mut r, 0, ce.src);
    attach(cx, &mut r, last, ce.dst);
    if let Some(&composite) = anchors.get(&i) {
        let g = &cx.cnodes[composite];
        let inward = cx.views[ce.src].kind == K::Hidden;
        let at = if inward { 0 } else { r.len() - 1 };
        let gdir = g.dir.unwrap_or(Dir::TopBottom);
        let near = matches!(gdir, Dir::TopBottom | Dir::LeftRight) == inward;
        let point = if gdir.vertical() {
            RoutePoint {
                x: r[at].x,
                y: g.y
                    + PAD
                    + if near {
                        cx.views[composite].title_h - g.h / 2.
                    } else {
                        g.h / 2.
                    },
                axis: 0,
            }
        } else {
            RoutePoint {
                x: g.x + PAD + if near { -g.w / 2. } else { g.w / 2. },
                y: r[at].y,
                axis: 1,
            }
        };
        if inward {
            r.insert(0, point);
        } else {
            r.push(point);
        }
    }
    route::route_path(&r, 0., end.trim(), Some(leaves), Some(arrives))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::FixedWidth;
    use crate::source::prepare;

    fn laid(source: &str) -> Laid {
        let d = parse(&prepare(source).expect("prepares")).expect("parses");
        layout(&d, &FixedWidth(0.6))
    }

    #[test]
    fn draws_the_reference_diagram() {
        let l = laid(
            "stateDiagram-v2\n  [*] --> Draft\n  Draft --> Submitted : submit\n  state Review {\n    [*] --> Screening\n    Screening --> Decision\n  }\n  Submitted --> Review\n  Review --> Published : approved\n  Review --> Draft : rejected\n  Published --> [*]\n",
        );
        let ids: Vec<_> = l.nodes.iter().map(|n| n.0.as_str()).collect();
        for id in [
            "root_start",
            "Draft",
            "Submitted",
            "Review",
            "Review_start",
            "Screening",
            "Decision",
            "Published",
            "root_end",
        ] {
            assert!(ids.contains(&id), "{id} is drawn");
        }
        let y = |id: &str| {
            l.nodes
                .iter()
                .find(|n| n.0 == id)
                .map(|n| n.2)
                .expect("a node")
        };
        assert!(y("root_start") < y("Draft") && y("Draft") < y("Submitted"));
        assert!(y("Review") < y("Published") && y("Published") < y("root_end"));
        assert_eq!(l.paths.len(), 8, "one path per transition");
        let texts: Vec<_> = l.scene.texts().collect();
        assert!(texts.contains(&"rejected") && texts.contains(&"Review"));
    }
}
