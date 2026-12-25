//! Class diagrams: classes drawn as boxes with a name band and member
//! compartments, relationships with UML markers, labels, and
//! cardinalities at their ends, notes, lollipop interfaces, and
//! namespaces drawn as the groups around their classes, laid out with
//! the compound layout that flowcharts use.
//!
//! The sizes, spacing, and drawing are ported from Pele's
//! `src/diagrams/class/render.ts`, `graph.ts`, and `markers.ts` (MIT, see
//! NOTICE). Styling does not change what is drawn, and a diagram that
//! runs across is not turned to fit a narrow window.

#![allow(clippy::many_single_char_names, clippy::similar_names)] // geometry reads best short

mod lex;
mod parse;

pub(crate) use parse::generics;

use std::collections::HashMap;

pub use parse::{Class, Config, Diagram, End, Member};

use crate::draw::{self, GROUP_PAD, HAIRLINE, rect, text_items};
use crate::label::{self, Label, decode_entities};
use crate::layout::compound::{self, CEdge, CNode, Dir, RoutePoint};
use crate::layout::layered::{Options, Size};
use crate::route::{self, Marker, circle};
use crate::scene::{Anchor, Font, Item, Measure, Paint, Role, Scene, Seg, Stroke, Weight, pt};
use crate::shapes::{RADIUS, end_side};
use crate::source::Line;
use crate::{Error, f32_of, js_round};

const SIZE: f64 = 14.;
const NAME: Font = Font::sans(14., Weight::Semibold);
const TITLE: Font = Font::sans(14., Weight::Regular);
const SMALL: Font = Font::sans(12., Weight::Regular);
const TINY: Font = Font::sans(11., Weight::Regular);
/// Pele's `round(tiny * 1.4)`.
const TINY_HEIGHT: f64 = 15.;
const MEMBER_LINE: f64 = 18.;
const NODE_SEP: f64 = 40.;
const EDGE_SEP: f64 = 16.;
const RANK_SEP: f64 = 56.;
const LOOP: f64 = 26.;
const PAD_X: f64 = 12.;
const TITLE_PAD: f64 = 8.;
const SECTION_PAD: f64 = 6.;
const EMPTY_SECTION: f64 = 10.;
const MIN_WIDTH: f64 = 64.;
const FOLD: f64 = 8.;
const PAD: f64 = 8.;
const TRIANGLE: f64 = 12.;
const DIAMOND: f64 = 16.;
const HALF: f64 = 6.;
const RING: f64 = 5.;

pub fn parse(lines: &[Line], config: Config) -> Result<Diagram, Error> {
    parse::parse(lines, config)
}

/// Lays out and draws a parsed class diagram.
pub fn draw(diagram: &Diagram, measure: &dyn Measure) -> Scene {
    layout(diagram, measure).scene
}

/// Where everything went, for tests to compare with Pele, and the scene
/// drawn from it.
pub struct Laid {
    pub scene: Scene,
    /// Each class, note, and interface: its id, center, and drawn size.
    pub nodes: Vec<(String, f64, f64, f64, f64)>,
    /// Each namespace: its id, top left corner, and size.
    pub groups: Vec<(String, f64, f64, f64, f64)>,
    /// Each drawn edge's path, notes' first.
    pub paths: Vec<Vec<Seg>>,
    /// The middle of each edge label.
    pub labels: Vec<(f64, f64)>,
    /// Each cardinality and its middle.
    pub cards: Vec<(String, f64, f64)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Group(usize),
    Class(usize),
    Note(usize),
    Interface(usize),
}

struct GNode {
    kind: Kind,
    id: String,
    label: String,
    parent: Option<usize>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pattern {
    Solid,
    Dashed,
    Dotted,
}

struct GEdge {
    source: Option<usize>,
    target: Option<usize>,
    label: String,
    start: Option<End>,
    end: Option<End>,
    title1: String,
    title2: String,
    pattern: Pattern,
}

/// What is drawn: Pele's `buildClassGraph`. Without hierarchical
/// namespaces only the declared ones are kept, each named in full.
#[allow(clippy::too_many_lines)] // a port of one function, kept whole to compare
fn graph(d: &Diagram) -> (Vec<GNode>, Vec<GEdge>) {
    let hier = d.config.hierarchical;
    let mut nodes = Vec::new();
    let mut edges = Vec::new();
    let mut ns_at: HashMap<&str, usize> = HashMap::new();
    for (k, ns) in d.namespaces.iter().enumerate() {
        if !hier && !ns.explicit {
            continue;
        }
        ns_at.insert(ns.id.as_str(), nodes.len());
        nodes.push(GNode {
            kind: Kind::Group(k),
            id: ns.id.clone(),
            label: if hier {
                ns.label.clone()
            } else {
                ns.id.clone()
            },
            parent: None,
        });
    }
    let ns_index: HashMap<&str, usize> = d
        .namespaces
        .iter()
        .enumerate()
        .map(|(k, n)| (n.id.as_str(), k))
        .collect();
    // the namespace a node is drawn in: its own, or without hierarchy the
    // nearest declared one around it.
    let ancestor = |id: Option<&str>| -> Option<usize> {
        let mut current = id?;
        for _ in 0..=d.namespaces.len() {
            if hier {
                return ns_at.get(current).copied();
            }
            let ns = &d.namespaces[*ns_index.get(current)?];
            if ns.explicit {
                return ns_at.get(current).copied();
            }
            current = ns.parent.as_deref()?;
        }
        None
    };
    for (k, ns) in d.namespaces.iter().enumerate() {
        if let Some(&at) = ns_at.get(ns.id.as_str()) {
            debug_assert!(matches!(nodes[at].kind, Kind::Group(g) if g == k));
            nodes[at].parent = if hier {
                ns.parent.as_deref().and_then(|p| ns_at.get(p).copied())
            } else {
                None
            };
        }
    }
    let mut class_at = vec![0; d.classes.len()];
    for (k, c) in d.classes.iter().enumerate() {
        class_at[k] = nodes.len();
        nodes.push(GNode {
            kind: Kind::Class(k),
            id: c.id.clone(),
            label: c.label.clone(),
            parent: ancestor(c.parent.as_deref()),
        });
    }
    for (k, note) in d.notes.iter().enumerate() {
        if let Some(target) = note.class.as_deref().and_then(|c| d.class(c)) {
            edges.push(GEdge {
                source: Some(nodes.len()),
                target: Some(class_at[target]),
                label: String::new(),
                start: None,
                end: None,
                title1: String::new(),
                title2: String::new(),
                pattern: Pattern::Dotted,
            });
        }
        nodes.push(GNode {
            kind: Kind::Note(k),
            id: note.id.clone(),
            label: note.text.clone(),
            parent: ancestor(note.parent.as_deref()),
        });
    }
    let mut interface_at: HashMap<&str, usize> = HashMap::new();
    for (k, item) in d.interfaces.iter().enumerate() {
        let owner = d.class(&item.class).map(|c| class_at[c]);
        interface_at.insert(item.id.as_str(), nodes.len());
        nodes.push(GNode {
            kind: Kind::Interface(k),
            id: item.id.clone(),
            label: item.label.clone(),
            parent: owner.and_then(|o| nodes[o].parent),
        });
    }
    let class_node = |id: &str| d.class(id).map(|c| class_at[c]);
    for r in &d.relations {
        let start_lollipop = r.end1 == Some(End::Lollipop) && r.end2.is_none();
        let end_lollipop = !start_lollipop && r.end2 == Some(End::Lollipop) && r.end1.is_none();
        edges.push(GEdge {
            source: if start_lollipop {
                interface_at.get(r.id1.as_str()).copied()
            } else {
                class_node(&r.id1)
            },
            target: if end_lollipop {
                interface_at.get(r.id2.as_str()).copied()
            } else {
                class_node(&r.id2)
            },
            label: r.label.clone().unwrap_or_default(),
            start: r.end1,
            end: r.end2,
            title1: r.title1.clone(),
            title2: r.title2.clone(),
            pattern: if r.dashed {
                Pattern::Dashed
            } else {
                Pattern::Solid
            },
        });
    }
    (nodes, edges)
}

/// A member line as drawn.
struct MemberLine {
    text: String,
    width: f64,
    classifier: Option<char>,
}

#[derive(Default)]
struct View {
    label: Label,
    w: f64,
    h: f64,
    annotations: Vec<String>,
    attributes: Vec<MemberLine>,
    methods: Vec<MemberLine>,
    title_h: f64,
    attributes_h: f64,
}

/// An end of an edge on a side of a node, as Pele's `End`.
struct EndAt {
    edge: usize,
    at: usize,
    toward: f64,
    room: f64,
    /// Whether the text of this end goes right of, or below, its line.
    after: bool,
}

fn width(measure: &dyn Measure, text: &str, font: Font) -> f64 {
    f64::from(measure.width(text, font))
}

fn italic(font: Font) -> Font {
    Font {
        italic: true,
        ..font
    }
}

fn member_line(m: &Member, measure: &dyn Measure) -> MemberLine {
    let font = if m.classifier == Some('*') {
        italic(SMALL)
    } else {
        SMALL
    };
    MemberLine {
        width: width(measure, &m.text, font),
        text: m.text.clone(),
        classifier: m.classifier,
    }
}

fn class_view(c: &Class, hide_empty: bool, measure: &dyn Measure) -> View {
    // the generic type is escaped so that `<T>` is not read as a tag.
    let generic = if c.generic.is_empty() {
        String::new()
    } else {
        format!(
            "&lt;{}&gt;",
            parse::generics(&c.generic)
                .replace('<', "&lt;")
                .replace('>', "&gt;")
        )
    };
    let label = label::layout(&format!("{}{generic}", c.label), NAME, measure, 4000.);
    let annotations: Vec<String> = c
        .annotations
        .iter()
        .map(|a| format!("\u{ab}{}\u{bb}", decode_entities(a).trim()))
        .collect();
    let attributes: Vec<MemberLine> = c
        .attributes
        .iter()
        .map(|m| member_line(m, measure))
        .collect();
    let methods: Vec<MemberLine> = c.methods.iter().map(|m| member_line(m, measure)).collect();
    let mut inner = label.width;
    for a in &annotations {
        inner = inner.max(width(measure, a, TINY));
    }
    for line in attributes.iter().chain(&methods) {
        inner = inner.max(line.width);
    }
    let sections = !(hide_empty && attributes.is_empty() && methods.is_empty());
    #[allow(clippy::cast_precision_loss)] // classes have few members
    let section = |count: usize| {
        if !sections {
            0.
        } else if count > 0 {
            2. * SECTION_PAD + count as f64 * MEMBER_LINE
        } else {
            EMPTY_SECTION
        }
    };
    #[allow(clippy::cast_precision_loss)] // classes have few annotations
    let title_h = 2. * TITLE_PAD
        + annotations.len() as f64 * TINY_HEIGHT
        + label.height.max(js_round(SIZE * 1.5));
    let attributes_h = section(attributes.len());
    View {
        w: (inner + 2. * PAD_X).max(MIN_WIDTH),
        h: title_h + attributes_h + section(methods.len()),
        label,
        annotations,
        attributes,
        methods,
        title_h,
        attributes_h,
    }
}

/// Lays out a parsed class diagram.
pub fn layout(d: &Diagram, measure: &dyn Measure) -> Laid {
    let (gnodes, gedges) = graph(d);
    let n = gnodes.len();
    let root_dir = Dir::named(&d.direction).unwrap_or(Dir::TopBottom);
    let mut children = vec![0usize; n];
    for g in &gnodes {
        if let Some(p) = g.parent {
            children[p] += 1;
        }
    }
    let crossed = crossed_groups(&gnodes, &gedges);
    let mut views: Vec<View> = Vec::with_capacity(n);
    let mut cnodes: Vec<CNode> = Vec::with_capacity(n);
    for (i, g) in gnodes.iter().enumerate() {
        let (view, mut c) = size_node(d, g, children[i] > 0, crossed[i], measure);
        c.parent = g.parent;
        c.seq = i;
        views.push(view);
        cnodes.push(c);
    }
    let (mut cedges, mut edges) =
        layout_edges(&gnodes, &gedges, &mut views, &mut cnodes, root_dir, measure);

    let lettered = edges
        .start_room
        .iter()
        .chain(&edges.end_room)
        .any(|&r| r > 0.);
    let options = Options {
        node_sep: NODE_SEP,
        edge_sep: EDGE_SEP,
        rank_sep: if lettered { RANK_SEP + 16. } else { RANK_SEP },
        port_sep: 20.,
        apart: true,
        ..Options::default()
    };
    let size = compound::layout(&mut cnodes, &mut cedges, root_dir, &options);
    spread_ends(&mut cedges, &cnodes, &views, &mut edges);
    for (i, ce) in cedges.iter_mut().enumerate() {
        run_out(&mut ce.route, edges.starts[i], edges.start_room[i], true);
        run_out(&mut ce.route, edges.ends[i], edges.end_room[i], false);
    }
    let cards = place_cards(&gedges, &cedges, &cnodes, &views, &edges, size);

    let ox = PAD - cards.min_x;
    let oy = PAD - cards.min_y;
    let drawing = Drawing {
        gnodes: &gnodes,
        gedges: &gedges,
        views: &views,
        cnodes: &cnodes,
        edges: &edges,
        ox,
        oy,
    };
    let nodes = drawing.nodes(&cedges);
    let mut lines = drawing.edges(&mut cedges, &cards.loop_at);
    let laid_cards: Vec<_> = cards
        .list
        .iter()
        .map(|(t, x, y)| (t.clone(), x + ox, y + oy))
        .collect();
    for (card, x, y) in cards.list {
        lines.labels.push(draw::text(
            x + ox,
            y + oy,
            card,
            TINY,
            Role::Muted,
            Anchor::Middle,
        ));
    }
    Laid {
        scene: Scene {
            width: f32_of((cards.max_x - cards.min_x + 2. * PAD).ceil()),
            height: f32_of((cards.max_y - cards.min_y + 2. * PAD).ceil()),
            items: nodes
                .clusters
                .into_iter()
                .chain(lines.edges)
                .chain(nodes.struck)
                .chain(lines.labels)
                .chain(nodes.shapes)
                .collect(),
        },
        nodes: nodes.laid,
        groups: nodes.laid_groups,
        paths: lines.paths,
        labels: lines.laid_labels,
        cards: laid_cards,
    }
}

/// The namespaces an edge may cross into, which are made wide enough
/// for the title to sit beside it.
fn crossed_groups(gnodes: &[GNode], gedges: &[GEdge]) -> Vec<bool> {
    let mut crossed = vec![false; gnodes.len()];
    for e in gedges {
        let (Some(s), Some(t)) = (e.source, e.target) else {
            continue;
        };
        let (a, b) = (gnodes[s].parent, gnodes[t].parent);
        if a == b {
            continue;
        }
        for start in [a, b] {
            let mut g = start;
            while let Some(at) = g {
                if crossed[at] {
                    break;
                }
                crossed[at] = true;
                g = gnodes[at].parent;
            }
        }
    }
    crossed
}

/// What is drawn for a node and its layout node, sized around its text.
fn size_node(
    d: &Diagram,
    g: &GNode,
    has_members: bool,
    crossed: bool,
    measure: &dyn Measure,
) -> (View, CNode) {
    let boxed = |label: Label, w: f64, h: f64| {
        let view = View {
            label,
            w,
            h,
            ..View::default()
        };
        (view, CNode::new(w, h))
    };
    match g.kind {
        Kind::Group(_) => {
            let label = label::layout(&g.label, TITLE, measure, 4000.);
            if !has_members {
                let w = (label.width + 2. * GROUP_PAD).max(80.);
                let h = label.height + 2. * GROUP_PAD;
                return boxed(label, w, h);
            }
            let mut c = draw::titled_group(&label);
            if crossed {
                c.min_w += (label.width + 24.).min(240.);
            }
            let view = View {
                label,
                ..View::default()
            };
            (view, c)
        }
        Kind::Class(k) => {
            let view = class_view(&d.classes[k], d.config.hide_empty, measure);
            let c = CNode::new(view.w, view.h);
            (view, c)
        }
        Kind::Note(_) => {
            let label = label::layout_markdown(&g.label, SMALL, measure, 260.);
            let w = (label.width + 2. * PAD_X).max(40.);
            let h = label.height + 2. * TITLE_PAD;
            boxed(label, w, h)
        }
        Kind::Interface(_) => {
            let label = label::layout(&g.label, SMALL, measure, 200.);
            let w = label.width.max(12.) + 4.;
            let h = label.height.max(12.);
            boxed(label, w, h)
        }
    }
}

/// The edges laid out, by layout edge: the graph edge each draws, its
/// label, the width of the text at each end (0 without), and the side
/// each end meets with whether its text goes after the line.
struct Edges {
    drawn: Vec<usize>,
    labels: Vec<Label>,
    start_room: Vec<f64>,
    end_room: Vec<f64>,
    starts: Vec<Option<(usize, bool)>>,
    ends: Vec<Option<(usize, bool)>>,
}

/// The layout's edges, between the nodes both their ends name. A self
/// loop widens its class to hold it; in a diagram that runs down, a
/// class that many edges leave or reach is widened until they and their
/// end text fit.
fn layout_edges(
    gnodes: &[GNode],
    gedges: &[GEdge],
    views: &mut [View],
    cnodes: &mut [CNode],
    root_dir: Dir,
    measure: &dyn Measure,
) -> (Vec<CEdge>, Edges) {
    let n = gnodes.len();
    let mut cedges = Vec::new();
    let mut edges = Edges {
        drawn: Vec::new(),
        labels: Vec::new(),
        start_room: Vec::new(),
        end_room: Vec::new(),
        starts: Vec::new(),
        ends: Vec::new(),
    };
    // per node: how many edges leave, the widest text at their ends, and
    // the same for the edges that arrive.
    let mut crowd = vec![0f64; n * 4];
    let mut meet = |item: usize, slot: usize, room: f64| {
        crowd[item * 4 + slot] += 1.;
        if room > crowd[item * 4 + slot + 1] {
            crowd[item * 4 + slot + 1] = room;
        }
    };
    for (k, e) in gedges.iter().enumerate() {
        let (Some(s), Some(t)) = (e.source, e.target) else {
            continue;
        };
        let label = label::layout_markdown(&e.label, SMALL, measure, 200.);
        let room = |text: &str| {
            if text.is_empty() {
                0.
            } else {
                width(measure, &decode_entities(text), TINY)
            }
        };
        let (sw, ew) = (room(&e.title1), room(&e.title2));
        if s == t {
            cnodes[s].w += 2. * (LOOP + draw::room(label.width, 12.));
        } else {
            meet(s, 0, sw);
            meet(t, 2, ew);
        }
        edges.start_room.push(sw);
        edges.end_room.push(ew);
        let mut c = CEdge::new(s, t);
        (c.label_w, c.label_h) = draw::label_room(&label);
        cedges.push(c);
        edges.drawn.push(k);
        edges.labels.push(label);
    }
    edges.starts = vec![None; cedges.len()];
    edges.ends = vec![None; cedges.len()];
    if root_dir.vertical() {
        for i in 0..n {
            if !matches!(gnodes[i].kind, Kind::Class(_)) {
                continue;
            }
            let mut need: f64 = 0.;
            for slot in [0, 2] {
                let count = crowd[i * 4 + slot];
                let room = crowd[i * 4 + slot + 1];
                if count > 1. {
                    need = need.max((count - 1.) * if room > 0. { room + 24. } else { 14. } + 24.);
                }
            }
            need = need.min(480.);
            if need > views[i].w {
                cnodes[i].w += need - views[i].w;
                views[i].w = need;
            }
        }
    }
    (cedges, edges)
}

/// Brings every edge to the middle of the side it meets; where several
/// share a side they spread along it in the order of where they come
/// from. Records the side each end meets in `edges`.
fn spread_ends(cedges: &mut [CEdge], cnodes: &[CNode], views: &[View], edges: &mut Edges) {
    let mut sides: HashMap<usize, Vec<EndAt>> = HashMap::new();
    let mut side_order: Vec<usize> = Vec::new();
    for (i, ce) in cedges.iter_mut().enumerate() {
        let (src, dst) = (ce.src, ce.dst);
        if src == dst || ce.route.len() < 2 {
            continue;
        }
        let last = ce.route.len() - 1;
        for (item, at, room, first) in [
            (src, 0, edges.start_room[i], true),
            (dst, last, edges.end_room[i], false),
        ] {
            let c = &cnodes[item];
            let route = &mut ce.route;
            let Some(side) = end_side(route[at].x, route[at].y, c.x, c.y, c.w, c.h) else {
                continue;
            };
            let slack = (c.w - views[item].w) / 2.;
            if side == 1 {
                route[at].x -= slack;
            } else if side == 3 {
                route[at].x += slack;
            }
            let across = side & 1 == 1;
            let next = if at == 0 { 1 } else { at - 1 };
            let coord = |p: &RoutePoint| if across { p.y } else { p.x };
            let toward = coord(&route[next]);
            let bend = toward - coord(&route[at]);
            let after = if across { bend > 0. } else { bend >= 0. };
            let key = item * 4 + side;
            let list = sides.entry(key).or_default();
            if list.is_empty() {
                side_order.push(key);
            }
            list.push(EndAt {
                edge: i,
                at,
                toward,
                room,
                after,
            });
            if first {
                edges.starts[i] = Some((side, after));
            } else {
                edges.ends[i] = Some((side, after));
            }
        }
    }
    let mut gaps: Vec<f64> = Vec::new();
    for key in side_order {
        let Some(mut list) = sides.remove(&key) else {
            continue;
        };
        if list.len() >= 2 {
            spread_side(cedges, cnodes, views, key, &mut list, &mut gaps);
        }
    }
}

/// Spreads the ends in `list`, which meet side `key & 3` of node
/// `key >> 2`, along the side, leaving room for their text.
fn spread_side(
    cedges: &mut [CEdge],
    cnodes: &[CNode],
    views: &[View],
    key: usize,
    list: &mut [EndAt],
    gaps: &mut Vec<f64>,
) {
    let item = key >> 2;
    let across = key & 1 == 1;
    let length = if across { views[item].h } else { views[item].w };
    list.sort_by(|a, b| a.toward.total_cmp(&b.toward).then(a.edge.cmp(&b.edge)));
    let mut total = 0.;
    gaps.resize(list.len().max(gaps.len()), 0.);
    for j in 0..list.len() - 1 {
        let (a, b) = (&list[j], &list[j + 1]);
        let mut gap = if across { 20. } else { 24. };
        if a.room > 0. && a.after {
            gap += if across { TINY_HEIGHT + 6. } else { a.room };
        }
        if b.room > 0. && !b.after {
            gap += if across { TINY_HEIGHT + 6. } else { b.room };
        }
        gaps[j] = gap;
        total += gap;
    }
    let scale = f64::min(1., (length - 24.) / total);
    if scale <= 0. {
        return;
    }
    let center = if across {
        cnodes[item].y
    } else {
        cnodes[item].x
    };
    let get = |p: &RoutePoint| if across { p.y } else { p.x };
    let set = |p: &mut RoutePoint, v: f64| {
        if across {
            p.y = v;
        } else {
            p.x = v;
        }
    };
    let mut at = center - total * scale / 2.;
    for (j, end) in list.iter().enumerate() {
        let route = &mut cedges[end.edge].route;
        // an edge that crosses the border of the node's namespace close
        // by runs straight to it.
        let forward = end.at == 0;
        let first = if forward { 1 } else { end.at - 1 };
        let mut border = None;
        let mut k = first;
        loop {
            if (get(&route[k]) - get(&route[first])).abs() >= 0.5 {
                break;
            }
            if on_border(cnodes, item, route[k].x, route[k].y) {
                border = Some(k);
                break;
            }
            if forward {
                if k + 1 >= route.len() {
                    break;
                }
                k += 1;
            } else {
                if k == 0 {
                    break;
                }
                k -= 1;
            }
        }
        if let Some(b) = border
            && (get(&route[first]) - at).abs() <= 24.
        {
            let (lo, hi) = if forward { (first, b) } else { (b, first) };
            for p in &mut route[lo..=hi] {
                set(p, at);
            }
        }
        set(&mut route[end.at], at);
        at += gaps[j] * scale;
    }
}

/// Whether `(x, y)` lies on the border of a namespace around `item`.
fn on_border(cnodes: &[CNode], item: usize, x: f64, y: f64) -> bool {
    let mut g = cnodes[item].parent;
    let mut hops = 0;
    while let Some(at) = g {
        if hops >= 10_000 {
            break;
        }
        let c = &cnodes[at];
        let (dx, dy) = ((x - c.x).abs(), (y - c.y).abs());
        if ((dy - c.h / 2.).abs() < 0.5 && dx <= c.w / 2. + 0.5)
            || ((dx - c.w / 2.).abs() < 0.5 && dy <= c.h / 2. + 0.5)
        {
            return true;
        }
        g = c.parent;
        hops += 1;
    }
    false
}

/// Makes an end with text, at the start of `route` or its end, run
/// straight for the length of the text.
fn run_out(route: &mut Vec<RoutePoint>, end: Option<(usize, bool)>, room: f64, first: bool) {
    let Some((side, _)) = end else { return };
    if room <= 0. {
        return;
    }
    let across = side & 1 == 1;
    let at = if first { 0 } else { route.len() - 1 };
    let next = if first { 1 } else { at - 1 };
    let along = |p: &RoutePoint| if across { p.x } else { p.y };
    let reach = (along(&route[next]) - along(&route[at])).abs();
    let length = f64::min(
        if across { room + 10. } else { TINY_HEIGHT + 6. },
        reach * 0.35,
    );
    if length < 4. {
        return;
    }
    let mut point = route[at];
    let sign = if side == 0 || side == 3 { -1. } else { 1. };
    if across {
        point.x += sign * length;
    } else {
        point.y += sign * length;
    }
    route.insert(if first { 1 } else { at }, point);
}

/// The cardinalities at the ends of edges, the bounds of the drawing
/// with them, and the number of each self loop on its class.
struct Cards {
    list: Vec<(String, f64, f64)>,
    min_x: f64,
    min_y: f64,
    max_x: f64,
    max_y: f64,
    loop_at: Vec<usize>,
}

impl Cards {
    /// Places the text `raw`, `w` wide, beside an end at `(x, y)` on
    /// `side`, before or `after` its line.
    fn add(&mut self, raw: &str, w: f64, (x, y): (f64, f64), side: usize, after: bool) {
        if raw.is_empty() {
            return;
        }
        let (mut cx, mut cy) = (x, y);
        if side & 1 == 1 {
            cx += if side == 3 { -1. } else { 1. } * (5. + w / 2.);
            cy += if after { 1. } else { -1. } * (7. + TINY_HEIGHT / 2.);
        } else {
            cx += if after { 1. } else { -1. } * (9. + w / 2.);
            cy += if side == 0 { -1. } else { 1. } * (3. + TINY_HEIGHT / 2.);
        }
        self.list.push((decode_entities(raw), cx, cy));
        self.min_x = self.min_x.min(cx - w / 2.);
        self.max_x = self.max_x.max(cx + w / 2.);
        self.min_y = self.min_y.min(cy - TINY_HEIGHT / 2.);
        self.max_y = self.max_y.max(cy + TINY_HEIGHT / 2.);
    }
}

fn place_cards(
    gedges: &[GEdge],
    cedges: &[CEdge],
    cnodes: &[CNode],
    views: &[View],
    edges: &Edges,
    size: Size,
) -> Cards {
    let mut cards = Cards {
        list: Vec::new(),
        min_x: 0.,
        min_y: 0.,
        max_x: size.width,
        max_y: size.height,
        loop_at: vec![0; cedges.len()],
    };
    let mut loop_seen: HashMap<usize, usize> = HashMap::new();
    for (i, ce) in cedges.iter().enumerate() {
        let e = &gedges[edges.drawn[i]];
        let (start_room, end_room) = (edges.start_room[i], edges.end_room[i]);
        if ce.src == ce.dst {
            let k = loop_seen.entry(ce.src).or_insert(0);
            cards.loop_at[i] = *k;
            #[allow(clippy::cast_precision_loss)] // few loops on a class
            let spread = (views[ce.src].h / 2. - 4.).min(8. + *k as f64 * 6.);
            *k += 1;
            let c = &cnodes[ce.src];
            let x = c.x + views[ce.src].w / 2.;
            cards.add(&e.title1, start_room, (x, c.y - spread), 1, false);
            cards.add(&e.title2, end_room, (x, c.y + spread), 1, true);
        } else if ce.route.len() >= 2 {
            let (first, last) = (ce.route[0], ce.route[ce.route.len() - 1]);
            let (fs, fa) = edges.starts[i].unwrap_or((2, true));
            let (ts, ta) = edges.ends[i].unwrap_or((0, true));
            cards.add(&e.title1, start_room, (first.x, first.y), fs, fa);
            cards.add(&e.title2, end_room, (last.x, last.y), ts, ta);
        }
    }
    cards
}

/// A laid out diagram to draw, moved by `(ox, oy)`.
struct Drawing<'a> {
    gnodes: &'a [GNode],
    gedges: &'a [GEdge],
    views: &'a [View],
    cnodes: &'a [CNode],
    edges: &'a Edges,
    ox: f64,
    oy: f64,
}

/// The nodes drawn, by layer: namespaces, the titles that go over the
/// edges, and classes, notes, and interfaces; and where each went.
struct DrawnNodes {
    clusters: Vec<Item>,
    struck: Vec<Item>,
    shapes: Vec<Item>,
    laid: Vec<(String, f64, f64, f64, f64)>,
    laid_groups: Vec<(String, f64, f64, f64, f64)>,
}

/// The edges drawn, their labels, and where each went.
struct DrawnEdges {
    edges: Vec<Item>,
    labels: Vec<Item>,
    paths: Vec<Vec<Seg>>,
    laid_labels: Vec<(f64, f64)>,
}

impl Drawing<'_> {
    fn nodes(&self, cedges: &[CEdge]) -> DrawnNodes {
        let (ox, oy) = (self.ox, self.oy);
        let crossings = if self
            .gnodes
            .first()
            .is_some_and(|g| matches!(g.kind, Kind::Group(_)))
        {
            draw::crossings(cedges)
        } else {
            HashMap::new()
        };
        let mut out = DrawnNodes {
            clusters: Vec::new(),
            struck: Vec::new(),
            shapes: Vec::new(),
            laid: Vec::new(),
            laid_groups: Vec::new(),
        };
        for (i, g) in self.gnodes.iter().enumerate() {
            let c = &self.cnodes[i];
            let view = &self.views[i];
            let (x, y) = (c.x + ox, c.y + oy);
            let (w, h) = if c.is_group {
                (c.w, c.h)
            } else {
                (view.w, view.h)
            };
            match g.kind {
                Kind::Group(_) => {
                    out.laid_groups
                        .push((g.id.clone(), x - w / 2., y - h / 2., w, h));
                    out.clusters
                        .push(draw::group_frame(x - w / 2., y - h / 2., w, h, RADIUS));
                    let title_x = if c.is_group {
                        draw::title_x(c, view.label.width, &crossings)
                    } else {
                        c.x
                    };
                    let title_y = y - h / 2. + 8. + view.label.height / 2.;
                    let title = text_items(&view.label, title_x + ox, title_y, Role::Muted);
                    if c.is_group && title_crossed(c, view.label.width, title_x, &crossings) {
                        out.struck
                            .extend(self.struck_patch(g, view, title_x + ox, title_y));
                        out.struck.extend(title);
                    } else {
                        out.clusters.extend(title);
                    }
                }
                Kind::Class(_) => {
                    out.laid.push((g.id.clone(), x, y, w, h));
                    draw_class(view, x, y, &mut out.shapes);
                }
                Kind::Note(_) => {
                    out.laid.push((g.id.clone(), x, y, w, h));
                    draw_note(view, x, y, &mut out.shapes);
                }
                Kind::Interface(_) => {
                    out.laid.push((g.id.clone(), x, y, w, h));
                    out.shapes.extend(text_items(&view.label, x, y, Role::Text));
                }
            }
        }
        out
    }

    /// The patch of its namespace's color that a title an edge runs
    /// through sits on, over the edges, centered at `(x, y)`.
    fn struck_patch(&self, g: &GNode, view: &View, x: f64, y: f64) -> [Item; 2] {
        let mut depth = 1;
        let mut p = g.parent;
        while let Some(at) = p {
            if depth >= 8 {
                break;
            }
            depth += 1;
            p = self.gnodes[at].parent;
        }
        let (pw, ph) = (view.label.width + 6., SIZE + 2.);
        let (px, py) = (x - pw / 2., y - ph / 2.);
        let tint = Paint {
            role: Role::SurfaceAlt,
            alpha: 1. - 0.5f32.powi(depth),
        };
        [
            rect(px, py, pw, ph, 2., Some(Paint::solid(Role::Canvas)), None),
            rect(px, py, pw, ph, 2., Some(tint), None),
        ]
    }

    fn edges(&self, cedges: &mut [CEdge], loop_at: &[usize]) -> DrawnEdges {
        let (ox, oy) = (self.ox, self.oy);
        let mut out = DrawnEdges {
            edges: Vec::new(),
            labels: Vec::new(),
            paths: Vec::new(),
            laid_labels: Vec::new(),
        };
        // where the next label of a class's loops starts: past its outermost
        // loop, and past the labels before it
        let mut loops: HashMap<usize, f64> = HashMap::new();
        for (ce, &k) in cedges.iter().zip(loop_at) {
            if ce.src == ce.dst {
                #[allow(clippy::cast_precision_loss)] // few loops on a class
                loops.insert(ce.src, LOOP + k as f64 * 8. + 4.);
            }
        }
        for (i, ce) in cedges.iter_mut().enumerate() {
            let e = &self.gedges[self.edges.drawn[i]];
            let label = &self.edges.labels[i];
            let (start_trim, end_trim) = (trim(e.start), trim(e.end));
            let path = if ce.src == ce.dst {
                let c = &self.cnodes[ce.src];
                let view = &self.views[ce.src];
                #[allow(clippy::cast_precision_loss)] // few loops on a class
                let k = loop_at[i] as f64;
                let x = c.x + ox + view.w / 2.;
                let y = c.y + oy;
                let spread = (view.h / 2. - 4.).min(8. + k * 6.);
                let reach = LOOP + k * 8.;
                let out = loops.entry(ce.src).or_default();
                ce.label_x = c.x + view.w / 2. + *out + ce.label_w / 2.;
                *out += ce.label_w;
                ce.label_y = c.y;
                route::EdgePath {
                    segs: vec![
                        Seg::Move(pt(x + start_trim, y - spread)),
                        Seg::Cubic(
                            pt(x + reach + start_trim, y - spread),
                            pt(x + reach + end_trim, y + spread),
                            pt(x + end_trim, y + spread),
                        ),
                    ],
                    start: (x, y - spread, -1., 0.),
                    end: (x, y + spread, -1., 0.),
                }
            } else {
                for p in &mut ce.route {
                    p.x += ox;
                    p.y += oy;
                }
                route::route_path(&ce.route, start_trim, end_trim, None, None)
            };
            let dash = match e.pattern {
                Pattern::Solid => None,
                Pattern::Dashed => Some((6., 4.)),
                Pattern::Dotted => Some((2., 4.)),
            };
            out.edges.push(Item::Path {
                segs: path.segs.clone(),
                fill: None,
                stroke: Some(Stroke {
                    role: Role::Line,
                    width: 1.,
                    dash,
                }),
            });
            let (sx, sy, sdx, sdy) = path.start;
            let (ex, ey, edx, edy) = path.end;
            marker(e.start, sx, sy, sdx, sdy, &mut out.edges);
            marker(e.end, ex, ey, edx, edy, &mut out.edges);
            out.paths.push(path.segs);
            if label.width > 0. {
                let (x, y) = (ce.label_x + ox, ce.label_y + oy);
                out.laid_labels.push((x, y));
                out.labels.extend(draw::edge_label(label, x, y));
            }
        }
        out
    }
}

fn draw_note(view: &View, x: f64, y: f64, out: &mut Vec<Item>) {
    let (r, t) = (view.w / 2., -view.h / 2.);
    out.push(Item::Path {
        segs: vec![
            Seg::Move(pt(x - r, y + t)),
            Seg::Line(pt(x + r - FOLD, y + t)),
            Seg::Line(pt(x + r, y + t + FOLD)),
            Seg::Line(pt(x + r, y - t)),
            Seg::Line(pt(x - r, y - t)),
            Seg::Close,
        ],
        fill: Some(Paint::solid(Role::SurfaceAlt)),
        stroke: HAIRLINE,
    });
    out.push(Item::Path {
        segs: vec![
            Seg::Move(pt(x + r - FOLD, y + t)),
            Seg::Line(pt(x + r - FOLD, y + t + FOLD)),
            Seg::Line(pt(x + r, y + t + FOLD)),
        ],
        fill: None,
        stroke: HAIRLINE,
    });
    out.extend(text_items(&view.label, x, y, Role::Text));
}

/// Whether an edge that enters at the top runs through a title placed at
/// `x`.
fn title_crossed(c: &CNode, width: f64, x: f64, crossings: &HashMap<i64, Vec<f64>>) -> bool {
    if width <= 0. {
        return false;
    }
    #[allow(clippy::cast_possible_truncation)] // diagram coordinates are small
    let Some(xs) = crossings.get(&((c.y - c.h / 2.).round() as i64)) else {
        return false;
    };
    let left = c.x - c.w / 2.;
    xs.iter()
        .any(|&cx| cx > left && cx < left + c.w && (cx - x).abs() < width / 2. + 4.)
}

fn draw_class(view: &View, x: f64, y: f64, out: &mut Vec<Item>) {
    let (w, h) = (view.w, view.h);
    let (left, top) = (x - w / 2., y - h / 2.);
    out.push(rect(
        left,
        top,
        w,
        h,
        RADIUS,
        Some(Paint::solid(Role::Surface)),
        HAIRLINE,
    ));
    let first = top + view.title_h;
    let second = first + view.attributes_h;
    if h > view.title_h {
        out.push(Item::Path {
            segs: vec![
                Seg::Move(pt(left, first)),
                Seg::Line(pt(left + w, first)),
                Seg::Move(pt(left, second)),
                Seg::Line(pt(left + w, second)),
            ],
            fill: None,
            stroke: HAIRLINE,
        });
    }
    let mut ty = top + TITLE_PAD;
    for a in &view.annotations {
        out.push(draw::text(
            x,
            ty + TINY_HEIGHT / 2.,
            a.clone(),
            TINY,
            Role::Muted,
            Anchor::Middle,
        ));
        ty += TINY_HEIGHT;
    }
    out.extend(text_items(
        &view.label,
        x,
        f64::midpoint(ty, first - TITLE_PAD),
        Role::Text,
    ));
    let lines = |list: &[MemberLine], from: f64, out: &mut Vec<Item>| {
        let mut mid = from + SECTION_PAD + MEMBER_LINE / 2.;
        for line in list {
            let font = if line.classifier == Some('*') {
                italic(SMALL)
            } else {
                SMALL
            };
            out.push(draw::text(
                left + PAD_X,
                mid,
                line.text.clone(),
                font,
                Role::Text,
                Anchor::Start,
            ));
            if line.classifier == Some('$') {
                // a static member is underlined, just below its baseline.
                let under = mid + f64::from(SMALL.size) * 0.35 + 1.5;
                out.push(Item::Path {
                    segs: vec![
                        Seg::Move(pt(left + PAD_X, under)),
                        Seg::Line(pt(left + PAD_X + line.width, under)),
                    ],
                    fill: None,
                    stroke: Some(Stroke::solid(Role::Text, 1.)),
                });
            }
            mid += MEMBER_LINE;
        }
    };
    lines(&view.attributes, first, out);
    lines(&view.methods, second, out);
}

/// How far the line stops short of the node, to meet the back of the
/// marker.
fn trim(end: Option<End>) -> f64 {
    match end {
        Some(End::Extension) => TRIANGLE,
        Some(End::Composition | End::Aggregation) => DIAMOND,
        Some(End::Lollipop) => 2. * RING,
        Some(End::Dependency) => Marker::Arrow.trim(),
        None => 0.,
    }
}

/// Draws an end marker with its tip at `(x, y)`, pointing along
/// `(dx, dy)`.
fn marker(end: Option<End>, x: f64, y: f64, dx: f64, dy: f64, out: &mut Vec<Item>) {
    let (nx, ny) = (-dy, dx);
    let line = Some(Stroke::solid(Role::Line, 1.));
    match end {
        Some(End::Extension) => {
            let (bx, by) = (x - dx * TRIANGLE, y - dy * TRIANGLE);
            out.push(Item::Path {
                segs: vec![
                    Seg::Move(pt(x, y)),
                    Seg::Line(pt(bx + nx * HALF, by + ny * HALF)),
                    Seg::Line(pt(bx - nx * HALF, by - ny * HALF)),
                    Seg::Close,
                ],
                fill: None,
                stroke: line,
            });
        }
        Some(kind @ (End::Composition | End::Aggregation)) => {
            let (mx, my) = (x - dx * DIAMOND / 2., y - dy * DIAMOND / 2.);
            let half = HALF - 1.;
            out.push(Item::Path {
                segs: vec![
                    Seg::Move(pt(x, y)),
                    Seg::Line(pt(mx + nx * half, my + ny * half)),
                    Seg::Line(pt(x - dx * DIAMOND, y - dy * DIAMOND)),
                    Seg::Line(pt(mx - nx * half, my - ny * half)),
                    Seg::Close,
                ],
                fill: (kind == End::Composition).then_some(Paint::solid(Role::Line)),
                stroke: line,
            });
        }
        Some(End::Lollipop) => out.push(Item::Path {
            segs: circle(x - dx * RING, y - dy * RING, RING),
            fill: None,
            stroke: line,
        }),
        Some(End::Dependency) => out.extend(Marker::Arrow.draw(x, y, dx, dy, Role::Line)),
        None => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::FixedWidth;
    use crate::source::prepare;

    #[test]
    fn draws_classes_with_members_and_cardinalities() {
        let d = parse(
            &prepare("classDiagram\n  namespace Shop {\n    class Order {\n      +total() Money\n      +List~Item~ items\n    }\n  }\n  Order \"1\" *-- \"many\" Item : contains\n")
                .expect("prepares"),
            Config::default(),
        )
        .expect("parses");
        let laid = layout(&d, &FixedWidth(0.6));
        let texts: Vec<_> = laid.scene.texts().collect();
        for t in [
            "Shop",
            "Order",
            "+total() : Money",
            "+List<Item> items",
            "contains",
            "1",
            "many",
        ] {
            assert!(texts.contains(&t), "{t} is drawn: {texts:?}");
        }
        assert_eq!(laid.paths.len(), 1);
        assert_eq!(laid.groups.len(), 1);
    }

    #[test]
    fn puts_a_crossed_namespace_title_over_the_edges() {
        let src = "classDiagram\n  namespace Company.Engineering.Backend {\n    class Developer {\n      +writeCode()\n    }\n  }\n  namespace Company.Engineering.Frontend {\n    class Designer {\n      +createMockup()\n    }\n  }\n  namespace Company {\n    class CEO {\n      +makeDecisions()\n    }\n  }\n  CEO --> Developer : oversees\n  CEO --> Designer : oversees\n";
        let lines = prepare(src).expect("prepares");
        let d = parse(
            &lines,
            Config {
                hierarchical: false,
                hide_empty: false,
            },
        )
        .expect("parses");
        let items = layout(&d, &FixedWidth(0.6)).scene.items;
        let title = items
            .iter()
            .position(
                |i| matches!(i, Item::Text { text, .. } if text == "Company.Engineering.Frontend"),
            )
            .expect("the title is drawn");
        let last_edge = items
            .iter()
            .rposition(|i| {
                matches!(
                    i,
                    Item::Path {
                        stroke: Some(Stroke {
                            role: Role::Line,
                            ..
                        }),
                        ..
                    }
                )
            })
            .expect("edges are drawn");
        assert!(
            title > last_edge,
            "the struck title is drawn over the edges"
        );
        assert!(matches!(
            items[title - 2],
            Item::Rect {
                fill: Some(Paint {
                    role: Role::Canvas,
                    ..
                }),
                ..
            }
        ));
    }

    #[test]
    fn labels_of_relations_from_a_class_to_itself_stay_apart() {
        for direction in ["LR", "TB"] {
            let source = format!(
                "classDiagram\n  direction {direction}\n  Node --> Node : left\n  Node --> Node : right\n  Node --> Node : parent\n"
            );
            let d = parse(&prepare(&source).expect("prepares"), Config::default()).expect("parses");
            let laid = layout(&d, &FixedWidth(0.6));
            let labels: Vec<_> = laid
                .scene
                .items
                .iter()
                .filter_map(|i| match i {
                    Item::Rect {
                        x,
                        w,
                        stroke: None,
                        fill: Some(paint),
                        ..
                    } if paint.role == Role::Canvas => Some((*x, x + w)),
                    _ => None,
                })
                .collect();
            assert_eq!(labels.len(), 3);
            assert!(
                labels.windows(2).all(|w| w[0].1 <= w[1].0),
                "{direction}: {labels:?}"
            );
            assert!(labels[2].1 <= laid.scene.width);
            // and off the curves: a cubic reaches 3/4 of the way to its handles
            for path in &laid.paths {
                let [Seg::Move(from), Seg::Cubic(a, ..)] = path[..] else {
                    panic!("{path:?} is a loop");
                };
                assert!(from.x + (a.x - from.x) * 0.75 <= labels[0].0, "{direction}");
            }
        }
    }
}
