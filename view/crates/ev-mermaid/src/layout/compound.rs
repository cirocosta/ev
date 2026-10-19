//! Layout of a graph whose nodes may be nested in groups. Each group is
//! laid out on its own, in its own direction, then placed in its parent
//! as a single box; an edge that crosses a group's border passes through
//! a port on the side facing its other end.
//!
//! Ported from Pele's `src/layout/compound.ts` (MIT, see NOTICE). Every
//! diagram drawn as nodes and edges (flowchart, state, class, and ER)
//! lays out through `layout`.

#![allow(clippy::too_many_lines)] // a port of typed-array code

use std::collections::HashMap;

use super::layered::{Kind, LEdge, LNode, Options, Size, layered, orient, rank};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dir {
    TopBottom,
    BottomTop,
    LeftRight,
    RightLeft,
}

impl Dir {
    /// The direction a Mermaid keyword (`TB`, `LR`, ...) names.
    pub fn named(keyword: &str) -> Option<Dir> {
        match keyword {
            "TD" | "TB" => Some(Dir::TopBottom),
            "BT" => Some(Dir::BottomTop),
            "LR" => Some(Dir::LeftRight),
            "RL" => Some(Dir::RightLeft),
            _ => None,
        }
    }

    pub fn vertical(self) -> bool {
        matches!(self, Dir::TopBottom | Dir::BottomTop)
    }

    fn flipped(self) -> bool {
        matches!(self, Dir::BottomTop | Dir::RightLeft)
    }
}

#[derive(Debug, Clone)]
pub struct CNode {
    pub w: f64,
    pub h: f64,
    pub parent: Option<usize>,
    pub is_group: bool,
    pub dir: Option<Dir>,
    pub pad_x: f64,
    pub pad_top: f64,
    pub pad_bottom: f64,
    pub min_w: f64,
    /// Declaration order; a group takes the smallest among its members.
    pub seq: usize,
    /// How much of a side its edges may spread along, across the flow.
    pub span: f64,
    pub x: f64,
    pub y: f64,
}

impl CNode {
    pub fn new(w: f64, h: f64) -> Self {
        Self {
            w,
            h,
            parent: None,
            is_group: false,
            dir: None,
            pad_x: 0.,
            pad_top: 0.,
            pad_bottom: 0.,
            min_w: 0.,
            seq: 0,
            span: 0.,
            x: 0.,
            y: 0.,
        }
    }

    /// A group, sized by the layout around its members and padding.
    pub fn group(pad_x: f64, pad_top: f64, pad_bottom: f64) -> Self {
        Self {
            is_group: true,
            pad_x,
            pad_top,
            pad_bottom,
            ..Self::new(0., 0.)
        }
    }
}

/// A point of a route, and whether the edge runs into it vertically
/// (axis 0) or horizontally (axis 1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RoutePoint {
    pub x: f64,
    pub y: f64,
    pub axis: u8,
}

#[derive(Debug, Clone, Default)]
pub struct CEdge {
    pub src: usize,
    pub dst: usize,
    pub minlen: i32,
    pub label_w: f64,
    pub label_h: f64,
    pub route: Vec<RoutePoint>,
    pub label_x: f64,
    pub label_y: f64,
}

impl CEdge {
    pub fn new(src: usize, dst: usize) -> Self {
        Self {
            src,
            dst,
            minlen: 1,
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    Top,
    Right,
    Bottom,
    Left,
}

impl Side {
    fn start(dir: Dir) -> Side {
        match dir {
            Dir::TopBottom => Side::Top,
            Dir::BottomTop => Side::Bottom,
            Dir::LeftRight => Side::Left,
            Dir::RightLeft => Side::Right,
        }
    }

    fn opposite(self) -> Side {
        match self {
            Side::Top => Side::Bottom,
            Side::Right => Side::Left,
            Side::Bottom => Side::Top,
            Side::Left => Side::Right,
        }
    }
}

#[derive(Debug, Clone)]
struct Port {
    e: usize,
    inner: usize,
    out: bool,
    side: Side,
    px: f64,
    py: f64,
    route: Vec<RoutePoint>,
}

#[derive(Debug, Clone, Copy)]
struct LevelEdge {
    e: usize,
    a: usize,
    b: usize,
}

#[derive(Debug)]
struct Level {
    /// The group the level lays out, or none for the root.
    id: Option<usize>,
    dir: Dir,
    items: Vec<usize>,
    edges: Vec<LevelEdge>,
    ports: Vec<Port>,
    /// Ports by edge * 2 + (0 out, 1 in).
    port_of: HashMap<usize, usize>,
    routes: HashMap<usize, Vec<RoutePoint>>,
    x: f64,
    y: f64,
}

impl Level {
    fn new(id: Option<usize>, dir: Dir) -> Self {
        Self {
            id,
            dir,
            items: Vec::new(),
            edges: Vec::new(),
            ports: Vec::new(),
            port_of: HashMap::new(),
            routes: HashMap::new(),
            x: 0.,
            y: 0.,
        }
    }
}

const MAX_PORTS: usize = 40_000;

/// Moves a finished layout by `(ox, oy)`.
pub fn shift(nodes: &mut [CNode], edges: &mut [CEdge], ox: f64, oy: f64) {
    for c in nodes.iter_mut() {
        c.x += ox;
        c.y += oy;
    }
    for e in edges.iter_mut() {
        for p in &mut e.route {
            p.x += ox;
            p.y += oy;
        }
        e.label_x += ox;
        e.label_y += oy;
    }
}

fn port_key(e: usize, out: bool) -> usize {
    e * 2 + usize::from(!out)
}

struct Compound<'a> {
    nodes: &'a mut [CNode],
    edges: &'a mut [CEdge],
    levels: Vec<Level>,
    /// The level of each group, by node.
    level_of: HashMap<Option<usize>, usize>,
    depth: Vec<usize>,
}

impl Compound<'_> {
    fn level(&self, id: Option<usize>) -> &Level {
        &self.levels[self.level_of[&id]]
    }

    fn parent_level(&self, item: usize) -> usize {
        self.level_of[&self.nodes[item].parent]
    }

    fn endpoint_below(&self, item: usize, e: usize, out: bool) -> bool {
        let edge = &self.edges[e];
        (if out { edge.src } else { edge.dst }) != item
    }

    /// The port of edge `e` on the inside of group `group`.
    fn inner_port(&self, group: usize, e: usize, out: bool) -> &Port {
        let level = self.level(Some(group));
        &level.ports[level.port_of[&port_key(e, out)]]
    }
}

/// The levels found so far on the way down the tree of groups, and each
/// node's depth in it.
struct Walk {
    levels: Vec<Level>,
    level_of: HashMap<Option<usize>, usize>,
    depth: Vec<usize>,
    placed: Vec<bool>,
}

impl Walk {
    /// Adds the level that lays out `group`'s members.
    fn open(&mut self, group: usize, dir: Dir, children: &[Vec<usize>]) {
        let mut level = Level::new(Some(group), dir);
        level.items.clone_from(&children[group]);
        self.level_of.insert(Some(group), self.levels.len());
        self.levels.push(level);
    }

    /// Places the items of the levels from `from` on, adding a level for
    /// each group among them, breadth first.
    fn descend(&mut self, from: usize, children: &[Vec<usize>], nodes: &[CNode]) {
        let mut q = from;
        while q < self.levels.len() {
            let (id, dir) = (self.levels[q].id, self.levels[q].dir);
            let items = self.levels[q].items.clone();
            for item in items {
                self.placed[item] = true;
                self.depth[item] = id.map_or(0, |g| self.depth[g] + 1);
                if nodes[item].is_group {
                    self.open(item, nodes[item].dir.unwrap_or(dir), children);
                }
            }
            q += 1;
        }
    }
}

/// Lays out `nodes` and `edges` in direction `root_dir`, writing node
/// centers, group sizes, and edge routes.
pub fn layout(nodes: &mut [CNode], edges: &mut [CEdge], root_dir: Dir, opt: &Options) -> Size {
    let n = nodes.len();
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut root_items = Vec::new();
    for i in 0..n {
        match nodes[i].parent {
            Some(p) if p < n && p != i && nodes[p].is_group => children[p].push(i),
            _ => {
                nodes[i].parent = None;
                root_items.push(i);
            }
        }
    }
    let mut walk = Walk {
        levels: vec![Level::new(None, root_dir)],
        level_of: HashMap::from([(None, 0usize)]),
        depth: vec![0usize; n],
        placed: vec![false; n],
    };
    walk.levels[0].items = root_items;
    walk.descend(0, &children, nodes);
    // groups that contain each other are unreachable from the root; lift
    // them out.
    for i in 0..n {
        if walk.placed[i] {
            continue;
        }
        if let Some(former) = nodes[i].parent {
            children[former].retain(|&c| c != i);
        }
        nodes[i].parent = None;
        walk.levels[0].items.push(i);
        walk.placed[i] = true;
        walk.depth[i] = 0;
        if nodes[i].is_group {
            let from = walk.levels.len();
            walk.open(i, nodes[i].dir.unwrap_or(root_dir), &children);
            walk.descend(from, &children, nodes);
        }
    }
    let Walk {
        mut levels,
        level_of,
        depth,
        ..
    } = walk;

    for q in (1..levels.len()).rev() {
        let seq = levels[q].items.iter().map(|&i| nodes[i].seq).min();
        if let (Some(seq), Some(id)) = (seq, levels[q].id) {
            nodes[id].seq = seq;
        }
    }
    for level in &mut levels {
        level
            .items
            .sort_by(|&a, &b| nodes[a].seq.cmp(&nodes[b].seq).then(a.cmp(&b)));
    }

    let mut c = Compound {
        nodes,
        edges,
        levels,
        level_of,
        depth,
    };
    c.limit_ports();
    let (loops, stray) = c.assign_edges();
    c.choose_sides();
    let total = c.lay_out_levels(opt);
    c.place_levels();
    c.join_routes();
    c.finish(&loops, &stray);
    total
}

impl Compound<'_> {
    /// Every group border an edge crosses costs a port; past the budget,
    /// an edge is drawn between the groups that hold its ends.
    fn limit_ports(&mut self) {
        let mut ports = 0;
        for ei in 0..self.edges.len() {
            let (mut a, mut b) = (self.edges[ei].src, self.edges[ei].dst);
            let mut crossed = 0;
            while self.depth[a] > self.depth[b] {
                a = self.nodes[a].parent.unwrap_or(a);
                crossed += 1;
            }
            while self.depth[b] > self.depth[a] {
                b = self.nodes[b].parent.unwrap_or(b);
                crossed += 1;
            }
            while a != b && self.nodes[a].parent != self.nodes[b].parent {
                a = self.nodes[a].parent.unwrap_or(a);
                b = self.nodes[b].parent.unwrap_or(b);
                crossed += 2;
            }
            if a == b {
                continue;
            }
            if ports + crossed > MAX_PORTS {
                self.edges[ei].src = a;
                self.edges[ei].dst = b;
            } else {
                ports += crossed;
            }
        }
    }

    /// Gives each edge to the level where its ends meet, with a port in
    /// every group it crosses on the way. Returns the self loops, and the
    /// edges between a group and its own member.
    fn assign_edges(&mut self) -> (Vec<usize>, Vec<usize>) {
        let mut loops = Vec::new();
        let mut stray = Vec::new();
        for ei in 0..self.edges.len() {
            self.edges[ei].route.clear();
            let (src, dst) = (self.edges[ei].src, self.edges[ei].dst);
            if src == dst {
                loops.push(ei);
                continue;
            }
            let (mut a, mut b) = (src, dst);
            let mut a_path = Vec::new();
            let mut b_path = Vec::new();
            while self.depth[a] > self.depth[b] {
                a_path.push(a);
                a = self.nodes[a].parent.unwrap_or(a);
            }
            while self.depth[b] > self.depth[a] {
                b_path.push(b);
                b = self.nodes[b].parent.unwrap_or(b);
            }
            if a == b {
                stray.push(ei);
                continue;
            }
            while self.nodes[a].parent != self.nodes[b].parent {
                a_path.push(a);
                b_path.push(b);
                a = self.nodes[a].parent.unwrap_or(a);
                b = self.nodes[b].parent.unwrap_or(b);
            }
            let at = self.parent_level(a);
            self.levels[at].edges.push(LevelEdge { e: ei, a, b });
            for (path, out) in [(a_path, true), (b_path, false)] {
                for inner in path {
                    let lv = self.parent_level(inner);
                    let level = &mut self.levels[lv];
                    level.port_of.insert(port_key(ei, out), level.ports.len());
                    level.ports.push(Port {
                        e: ei,
                        inner,
                        out,
                        side: Side::Top,
                        px: 0.,
                        py: 0.,
                        route: Vec::new(),
                    });
                }
            }
        }
        (loops, stray)
    }

    /// Builds the flat graph of one level: its items, the edges between
    /// them, and a port node for each edge that crosses its border along
    /// the flow. `sized` uses the items' sizes and inner port offsets.
    fn build(&self, q: usize, sized: bool) -> (Vec<LNode>, Vec<LEdge>, Vec<Option<usize>>) {
        let level = &self.levels[q];
        let vertical = level.dir.vertical();
        let start = Side::start(level.dir);
        let mut local = HashMap::new();
        let mut lnodes = Vec::new();
        for (i, &item) in level.items.iter().enumerate() {
            local.insert(item, i);
            let node = &self.nodes[item];
            let mut ln = if sized {
                if vertical {
                    LNode::new(node.w, node.h, Kind::Node)
                } else {
                    LNode::new(node.h, node.w, Kind::Node)
                }
            } else {
                LNode::new(0., 0., Kind::Node)
            };
            ln.span = if node.is_group {
                node.span.min(ln.w - 2. * node.pad_x)
            } else {
                node.span
            };
            lnodes.push(ln);
        }
        let held = |item: usize, ei: usize, out: bool| {
            self.nodes[item].is_group && self.endpoint_below(item, ei, out)
        };
        let offset = |item: usize, ei: usize, out: bool| {
            if !sized || !held(item, ei, out) {
                return 0.;
            }
            let port = self.inner_port(item, ei, out);
            let node = &self.nodes[item];
            if vertical {
                port.px - node.w / 2.
            } else {
                port.py - node.h / 2.
            }
        };
        let mut ledges = Vec::new();
        for le in &level.edges {
            let e = &self.edges[le.e];
            let mut edge = LEdge::new(local[&le.a], local[&le.b], e.minlen);
            if sized {
                edge.label_w = if vertical { e.label_w } else { e.label_h };
                edge.label_h = if vertical { e.label_h } else { e.label_w };
                edge.tail_dx = offset(le.a, le.e, true);
                edge.head_dx = offset(le.b, le.e, false);
                edge.tail_fixed = held(le.a, le.e, true);
                edge.head_fixed = held(le.b, le.e, false);
            }
            ledges.push(edge);
        }
        let mut dummies = vec![None; level.ports.len()];
        for (i, port) in level.ports.iter().enumerate() {
            if port.side == start || port.side == start.opposite() {
                let d = lnodes.len();
                let kind = if port.side == start {
                    Kind::StartPort
                } else {
                    Kind::EndPort
                };
                lnodes.push(LNode::new(0., 0., kind));
                dummies[i] = Some(d);
                let inner = local[&port.inner];
                let mut edge = if port.out {
                    LEdge::new(inner, d, 1)
                } else {
                    LEdge::new(d, inner, 1)
                };
                if port.out {
                    edge.tail_dx = offset(port.inner, port.e, true);
                    edge.tail_fixed = held(port.inner, port.e, true);
                } else {
                    edge.head_dx = offset(port.inner, port.e, false);
                    edge.head_fixed = held(port.inner, port.e, false);
                }
                ledges.push(edge);
            } else {
                lnodes[local[&port.inner]].pin = if matches!(port.side, Side::Top | Side::Left) {
                    -1
                } else {
                    1
                };
            }
        }
        (lnodes, ledges, dummies)
    }

    /// Top-down: ranks each level to learn which side of a group every
    /// crossing edge leaves from.
    fn choose_sides(&mut self) {
        for q in 0..self.levels.len() {
            let updates: Vec<(usize, usize, bool, Side)> = self.levels[q]
                .ports
                .iter()
                .filter(|p| {
                    self.nodes[p.inner].is_group && self.endpoint_below(p.inner, p.e, p.out)
                })
                .map(|p| (p.inner, p.e, p.out, p.side))
                .collect();
            for (group, e, out, side) in updates {
                self.set_inner_side(group, e, out, side);
            }
            if self.levels[q].edges.is_empty() {
                continue;
            }
            let needed = self.levels[q].edges.iter().any(|le| {
                let e = &self.edges[le.e];
                (self.nodes[le.a].is_group && e.src != le.a)
                    || (self.nodes[le.b].is_group && e.dst != le.b)
            });
            if !needed {
                continue;
            }
            let (mut lnodes, mut ledges, _) = self.build(q, false);
            orient(&lnodes, &mut ledges);
            rank(&mut lnodes, &ledges, 1);
            let start = Side::start(self.levels[q].dir);
            let level_edges = self.levels[q].edges.clone();
            for (i, le) in level_edges.iter().enumerate() {
                let (src, dst) = (self.edges[le.e].src, self.edges[le.e].dst);
                let a_above = !ledges[i].reversed;
                if self.nodes[le.a].is_group && src != le.a {
                    let side = if a_above { start.opposite() } else { start };
                    self.set_inner_side(le.a, le.e, true, side);
                }
                if self.nodes[le.b].is_group && dst != le.b {
                    let side = if a_above { start } else { start.opposite() };
                    self.set_inner_side(le.b, le.e, false, side);
                }
            }
        }
    }

    fn set_inner_side(&mut self, group: usize, e: usize, out: bool, side: Side) {
        let lv = self.level_of[&Some(group)];
        let level = &mut self.levels[lv];
        let k = level.port_of[&port_key(e, out)];
        level.ports[k].side = side;
    }

    /// Bottom-up: lays out each level now that its groups' sizes are
    /// known. Returns the size of the whole.
    fn lay_out_levels(&mut self, opt: &Options) -> Size {
        let mut total = Size::default();
        for q in (0..self.levels.len()).rev() {
            let (mut lnodes, mut ledges, dummies) = self.build(q, true);
            let size = layered(&mut lnodes, &mut ledges, opt);
            let level = &self.levels[q];
            let group = level.id.map(|g| self.nodes[g].clone());
            let vertical = level.dir.vertical();
            let flip = level.dir.flipped();
            let (content_w, content_h) = if vertical {
                (size.width, size.height)
            } else {
                (size.height, size.width)
            };
            let pad_x = group.as_ref().map_or(0., |g| g.pad_x);
            let pad_top = group.as_ref().map_or(0., |g| g.pad_top);
            let box_w = (content_w + 2. * pad_x).max(group.as_ref().map_or(0., |g| g.min_w));
            let box_h = content_h + pad_top + group.as_ref().map_or(0., |g| g.pad_bottom);
            let off_x = (box_w - content_w) / 2.;
            let off_y = pad_top;
            let tx = |lx: f64, ly: f64| {
                off_x
                    + if vertical {
                        lx
                    } else if flip {
                        size.height - ly
                    } else {
                        ly
                    }
            };
            let ty = |lx: f64, ly: f64| {
                off_y
                    + if vertical {
                        if flip { size.height - ly } else { ly }
                    } else {
                        lx
                    }
            };
            let axis = u8::from(!vertical);
            let convert = |points: &[f64]| -> Vec<RoutePoint> {
                points
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|p| RoutePoint {
                        x: tx(p[0], p[1]),
                        y: ty(p[0], p[1]),
                        axis,
                    })
                    .collect()
            };

            let items = level.items.clone();
            for (i, &item) in items.iter().enumerate() {
                self.nodes[item].x = tx(lnodes[i].x, lnodes[i].y);
                self.nodes[item].y = ty(lnodes[i].x, lnodes[i].y);
            }
            let level_edges = level.edges.clone();
            let mut routes = HashMap::new();
            for (i, le) in level_edges.iter().enumerate() {
                let edge = &ledges[i];
                routes.insert(le.e, convert(&edge.points));
                let e = &mut self.edges[le.e];
                if e.label_w > 0. {
                    e.label_x = tx(edge.label_x, edge.label_y);
                    e.label_y = ty(edge.label_x, edge.label_y);
                }
            }
            let mut k = level_edges.len();
            let ports = self.levels[q].ports.clone();
            let mut done_ports = Vec::with_capacity(ports.len());
            for (i, mut port) in ports.into_iter().enumerate() {
                let to_border = |side: Side, x: f64, y: f64| match side {
                    Side::Top => (x, 0.),
                    Side::Bottom => (x, box_h),
                    Side::Left => (0., y),
                    Side::Right => (box_w, y),
                };
                if dummies[i].is_some() {
                    let mut route = convert(&ledges[k].points);
                    k += 1;
                    let at = if port.out { route.len() - 1 } else { 0 };
                    let (bx, by) = to_border(port.side, route[at].x, route[at].y);
                    let point = RoutePoint { x: bx, y: by, axis };
                    if port.out {
                        route.push(point);
                    } else {
                        route.insert(0, point);
                    }
                    port.px = bx;
                    port.py = by;
                    port.route = route;
                    done_ports.push(port);
                    continue;
                }
                let item = &self.nodes[port.inner];
                let (mut ix, mut iy) = (item.x, item.y);
                if item.is_group && self.endpoint_below(port.inner, port.e, port.out) {
                    let inner = self.inner_port(port.inner, port.e, port.out);
                    ix += inner.px - item.w / 2.;
                    iy += inner.py - item.h / 2.;
                } else {
                    match port.side {
                        Side::Top => iy -= item.h / 2.,
                        Side::Bottom => iy += item.h / 2.,
                        Side::Left => ix -= item.w / 2.,
                        Side::Right => ix += item.w / 2.,
                    }
                }
                let (bx, by) = to_border(port.side, ix, iy);
                let a = u8::from(!matches!(port.side, Side::Top | Side::Bottom));
                port.px = bx;
                port.py = by;
                let inside = RoutePoint {
                    x: ix,
                    y: iy,
                    axis: a,
                };
                let border = RoutePoint {
                    x: bx,
                    y: by,
                    axis: a,
                };
                port.route = if port.out {
                    vec![inside, border]
                } else {
                    vec![border, inside]
                };
                done_ports.push(port);
            }
            let level = &mut self.levels[q];
            level.ports = done_ports;
            level.routes = routes;
            match level.id {
                Some(g) => {
                    self.nodes[g].w = box_w;
                    self.nodes[g].h = box_h;
                }
                None => {
                    total = Size {
                        width: box_w,
                        height: box_h,
                    };
                }
            }
        }
        total
    }

    /// Top-down: turns positions inside each box into diagram
    /// coordinates.
    fn place_levels(&mut self) {
        for q in 0..self.levels.len() {
            let (ox, oy) = (self.levels[q].x, self.levels[q].y);
            let items = self.levels[q].items.clone();
            for item in items {
                let node = &mut self.nodes[item];
                node.x += ox;
                node.y += oy;
                if node.is_group {
                    let (x, y) = (node.x - node.w / 2., node.y - node.h / 2.);
                    let child = self.level_of[&Some(item)];
                    self.levels[child].x = x;
                    self.levels[child].y = y;
                }
            }
        }
    }

    fn join_routes(&mut self) {
        fn append(route: &mut Vec<RoutePoint>, part: &[RoutePoint], ox: f64, oy: f64) {
            for p in part {
                let (x, y) = (p.x + ox, p.y + oy);
                if let Some(last) = route.last()
                    && (last.x - x).abs() < 0.01
                    && (last.y - y).abs() < 0.01
                {
                    continue;
                }
                route.push(RoutePoint { x, y, axis: p.axis });
            }
        }
        for q in 0..self.levels.len() {
            let level_edges = self.levels[q].edges.clone();
            let id = self.levels[q].id;
            for le in level_edges {
                let mut route = Vec::new();
                let mut item = self.edges[le.e].src;
                while self.nodes[item].parent != id {
                    let lv = self.parent_level(item);
                    let level = &self.levels[lv];
                    let port = &level.ports[level.port_of[&port_key(le.e, true)]];
                    append(&mut route, &port.route, level.x, level.y);
                    item = self.nodes[item].parent.unwrap_or(item);
                }
                let level = &self.levels[q];
                append(&mut route, &level.routes[&le.e], level.x, level.y);
                let mut inward = Vec::new();
                let mut item = self.edges[le.e].dst;
                while self.nodes[item].parent != id {
                    inward.push(self.parent_level(item));
                    item = self.nodes[item].parent.unwrap_or(item);
                }
                for &lv in inward.iter().rev() {
                    let level = &self.levels[lv];
                    let port = &level.ports[level.port_of[&port_key(le.e, false)]];
                    append(&mut route, &port.route, level.x, level.y);
                }
                let (lx, ly) = (self.levels[q].x, self.levels[q].y);
                let e = &mut self.edges[le.e];
                e.route = route;
                if e.label_w > 0. {
                    e.label_x += lx;
                    e.label_y += ly;
                }
            }
        }
    }

    fn finish(&mut self, loops: &[usize], stray: &[usize]) {
        for &ei in stray {
            let (a, b) = (
                &self.nodes[self.edges[ei].src],
                &self.nodes[self.edges[ei].dst],
            );
            let (ax, ay, bx, by) = (a.x, a.y, b.x, b.y);
            let e = &mut self.edges[ei];
            e.route = vec![
                RoutePoint {
                    x: ax,
                    y: ay,
                    axis: 0,
                },
                RoutePoint {
                    x: bx,
                    y: by,
                    axis: 0,
                },
            ];
            e.label_x = f64::midpoint(ax, bx);
            e.label_y = f64::midpoint(ay, by);
        }
        for &ei in loops {
            let node = &self.nodes[self.edges[ei].src];
            let (x, y, w) = (node.x, node.y, node.w);
            let e = &mut self.edges[ei];
            e.label_x = x + w / 2. + 28. + e.label_w / 2.;
            e.label_y = y;
        }
    }
}
