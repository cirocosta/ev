//! Shared global ranking, ordered lane bands and bounded orthogonal routes.
//!
//! Unlike Pele's iterative dummy-node optimization, this layout reserves an
//! edge track in each source rank's gap. Work and route storage stay bounded
//! by the input nodes and edges, even for dense graphs and long links.

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::draw;
use crate::label::Label;
use crate::layout::compound::{CEdge, CNode, Dir, RoutePoint};
use crate::layout::layered::{self, Kind, LEdge, LNode, Options, Size};
use crate::scene::{Item, Paint, Role};

const PAD: f64 = 24.;
const PITCH: f64 = 12.;

pub(super) fn draw_group(
    c: &CNode,
    title: &Label,
    crossings: &HashMap<i64, Vec<f64>>,
) -> (Item, Vec<Item>) {
    if c.parent.is_some() {
        return draw::group(c, title, crossings);
    }
    let frame = draw::rect(
        c.x - c.w / 2.,
        c.y - c.h / 2.,
        c.w,
        c.h,
        0.,
        None,
        draw::HAIRLINE,
    );
    // the header always occupies the top band, even for horizontal flow;
    // this keeps long, unrotated titles readable without oversized sidebars.
    let mut items = vec![draw::rect(
        c.x - c.w / 2.,
        c.y - c.h / 2.,
        c.w,
        c.pad_top,
        0.,
        Some(Paint::solid(Role::SurfaceAlt)),
        draw::HAIRLINE,
    )];
    items.extend(draw::text_items(
        title,
        c.x,
        c.y - c.h / 2. + c.pad_top / 2.,
        Role::Muted,
    ));
    (frame, items)
}

struct Bands {
    lanes: Vec<usize>,
    lane_of: Vec<usize>,
    depth: Vec<f64>,
    real: Vec<usize>,
    rank: Vec<usize>,
    rows: Vec<Vec<usize>>,
    values: Vec<i32>,
    channels: Vec<Option<usize>>,
    slots: Vec<usize>,
    slot_width: Vec<f64>,
    slot_offset: Vec<f64>,
    lane_width: Vec<f64>,
}

impl Bands {
    fn new(nodes: &[CNode], edges: &[CEdge], dir: Dir) -> Self {
        let lanes: Vec<_> = nodes
            .iter()
            .enumerate()
            .filter(|(_, c)| c.is_group && c.parent.is_none())
            .map(|(i, _)| i)
            .collect();
        let mut lane_of = vec![0; nodes.len()];
        let mut depth = vec![0.; nodes.len()];
        let mut child = vec![false; nodes.len()];
        for c in nodes {
            if let Some(p) = c.parent {
                child[p] = true;
            }
        }
        for (i, c) in nodes.iter().enumerate() {
            let mut root = i;
            let mut parent = c.parent;
            // parser bounds nesting; the hop limit also makes ownership explicit.
            for _ in 0..nodes.len() {
                let Some(p) = parent else { break };
                root = p;
                if nodes[p].parent.is_some() {
                    depth[i] += nodes[p]
                        .pad_top
                        .max(nodes[p].pad_x)
                        .max(nodes[p].pad_bottom)
                        .max(nodes[p].min_w / 2.);
                }
                parent = nodes[p].parent;
            }
            lane_of[i] = lanes.iter().position(|&l| l == root).unwrap_or(0);
        }
        let real: Vec<_> = (0..nodes.len())
            .filter(|&i| !nodes[i].is_group || (nodes[i].parent.is_some() && !child[i]))
            .collect();
        let mut index = vec![None; nodes.len()];
        let mut ranked: Vec<_> = real
            .iter()
            .enumerate()
            .map(|(k, &i)| {
                index[i] = Some(k);
                let c = &nodes[i];
                if dir.vertical() {
                    LNode::new(c.w, c.h, Kind::Node)
                } else {
                    LNode::new(c.h, c.w, Kind::Node)
                }
            })
            .collect();
        let mut links: Vec<_> = edges
            .iter()
            .filter_map(|e| {
                let (a, b) = (index[e.src]?, index[e.dst]?);
                (a != b).then(|| LEdge::new(a, b, e.minlen))
            })
            .collect();
        layered::orient(&ranked, &mut links);
        layered::rank(&mut ranked, &links, 1);
        // store only occupied ranks: no dummy expansion or sparse-rank allocation.
        let mut ranks = BTreeMap::new();
        for c in &ranked {
            ranks.insert(c.rank, 0);
        }
        for (k, value) in ranks.values_mut().enumerate() {
            *value = k;
        }
        let mut rank = vec![0; nodes.len()];
        let mut rows = vec![Vec::new(); ranks.len()];
        for (&i, c) in real.iter().zip(&ranked) {
            rank[i] = ranks[&c.rank];
            rows[rank[i]].push(i);
        }
        let channels = channels(nodes, edges, &rank, &lane_of);
        Self {
            lanes,
            lane_of,
            depth,
            real,
            rank,
            rows,
            values: ranks.into_keys().collect(),
            channels,
            slots: vec![],
            slot_width: vec![],
            slot_offset: vec![],
            lane_width: vec![],
        }
    }

    fn row_usage(
        &self,
        nodes: &[CNode],
        row: &[usize],
        sideways: bool,
        sep: f64,
        used: &mut [f64],
    ) {
        // Reset only slots this row can read, including shared slots.
        for &i in row {
            used[self.slots[i]] = 0.;
        }
        for &i in row {
            used[self.slots[i]] +=
                (if sideways { nodes[i].h } else { nodes[i].w }) + 2. * self.depth[i] + sep;
        }
    }

    fn reserve_slots(&mut self, nodes: &[CNode], sideways: bool, sep: f64, used: &mut [f64]) {
        self.slots = (0..nodes.len())
            .map(|i| {
                if nodes[i].is_group {
                    i
                } else {
                    nodes[i].parent.unwrap_or(i)
                }
            })
            .collect();
        self.slot_width = vec![0.; nodes.len()];
        self.slot_offset = vec![0.; nodes.len()];
        self.lane_width = vec![0.; self.lanes.len().max(1)];
        for row in &self.rows {
            self.row_usage(nodes, row, sideways, sep, used);
            for &i in row {
                let slot = self.slots[i];
                self.slot_width[slot] = self.slot_width[slot].max(used[slot]);
            }
        }
        // ancestry order keeps every subtree contiguous even when declarations
        // are nested later by reference. Direct children share their own slot.
        let mut order: Vec<_> = (0..nodes.len())
            .filter(|&i| self.slot_width[i] > 0.)
            .collect();
        order.sort_by_key(|&i| ownership_path(nodes, i));
        for i in order {
            let lane = self.lane_of[i];
            self.slot_offset[i] = self.lane_width[lane];
            self.lane_width[lane] += self.slot_width[i];
        }
    }
}

pub(super) fn layout(nodes: &mut [CNode], edges: &mut [CEdge], dir: Dir, opt: &Options) -> Size {
    if nodes.is_empty() {
        return Size::default();
    }
    for c in nodes.iter_mut().filter(|c| c.is_group) {
        c.w = c.min_w.max(60.);
        c.h = c.pad_top + PAD;
    }
    let mut bands = Bands::new(nodes, edges, dir);
    let sideways = !dir.vertical();
    // Reuse the usage table across both phases and all ranks; row_usage
    // initializes exactly the entries a rank will read.
    let mut used = vec![0.; nodes.len()];
    bands.reserve_slots(nodes, sideways, opt.node_sep, &mut used);
    let separated = edges.iter().any(|e| {
        bands.lane_of[e.src] != bands.lane_of[e.dst]
            && nodes[e.src].is_group
            && nodes[e.dst].is_group
    });
    let (starts, header, margin) = lane_bands(nodes, edges, &bands, sideways, separated);
    let count = starts.len() - 1;
    let (top, bottom, mut length) = rank_bands(nodes, edges, &bands, header, sideways, opt);
    let mut cursor = vec![0.; nodes.len()];
    for (r, row) in bands.rows.iter().enumerate() {
        place_row(
            nodes,
            row,
            &bands,
            &starts,
            margin,
            header,
            sideways,
            top[r].midpoint(bottom[r]),
            opt.node_sep,
            &mut used,
            &mut cursor,
        );
    }
    if sideways {
        for &i in &bands.lanes {
            length = length.max(nodes[i].min_w + 2. * PAD);
        }
    }
    let size = if sideways {
        Size {
            width: length,
            height: starts[count],
        }
    } else {
        Size {
            width: starts[count],
            height: length,
        }
    };
    finish_groups(nodes, &bands, &starts, header, dir, length, separated);
    routes(
        nodes, edges, &bands, &top, &bottom, &starts, header, dir, length,
    );
    size
}

fn rank_bands(
    nodes: &[CNode],
    edges: &[CEdge],
    bands: &Bands,
    header: f64,
    sideways: bool,
    opt: &Options,
) -> (Vec<f64>, Vec<f64>, f64) {
    // group routes are centered between frames, including when no ranks exist.
    let label_margin = edges
        .iter()
        .filter(|e| nodes[e.src].is_group || nodes[e.dst].is_group)
        .map(|e| if sideways { e.label_w } else { e.label_h })
        .fold(0., f64::max)
        / 2.;
    let along_head = if sideways { PAD } else { header + PAD } + label_margin;
    let mut top = vec![0.; bands.rows.len()];
    let mut bottom = top.clone();
    let mut gaps = vec![opt.rank_sep; bands.rows.len()];
    for (gap, ranks) in gaps.iter_mut().zip(bands.values.windows(2)) {
        *gap *= f64::from(ranks[1] - ranks[0]);
    }
    let mut along: Vec<_> = nodes
        .iter()
        .map(|c| if sideways { c.w } else { c.h })
        .collect();
    for edge in edges {
        if edge.src == edge.dst {
            // loop labels are centered along the flow; cubic controls can
            // spread as far as a full node dimension on either side.
            let node = &nodes[edge.src];
            let size = if sideways { node.w } else { node.h };
            let label = if sideways { edge.label_w } else { edge.label_h };
            along[edge.src] = along[edge.src].max(label).max(2. * size);
        }
        if edge.src != edge.dst && !gaps.is_empty() {
            gaps[bands.rank[edge.src]] += if sideways { edge.label_w } else { edge.label_h } + 20.;
        }
    }
    let mut at = along_head;
    for (r, row) in bands.rows.iter().enumerate() {
        let depth = row
            .iter()
            .map(|&i| along[i] + 2. * bands.depth[i])
            .fold(40., f64::max);
        top[r] = at;
        bottom[r] = at + depth;
        at += depth + gaps[r];
    }
    (top, bottom, at + PAD + label_margin)
}

fn finish_groups(
    nodes: &mut [CNode],
    bands: &Bands,
    starts: &[f64],
    header: f64,
    dir: Dir,
    length: f64,
    separated: bool,
) {
    let sideways = !dir.vertical();
    for &i in &bands.real {
        if matches!(dir, Dir::RightLeft) {
            nodes[i].x = length - nodes[i].x;
        }
        if matches!(dir, Dir::BottomTop) {
            nodes[i].y = length + header - nodes[i].y;
        }
    }
    inner_groups(nodes);
    for (k, &i) in bands.lanes.iter().enumerate() {
        let c = &mut nodes[i];
        (c.x, c.y, c.w, c.h) = if sideways {
            (
                length / 2.,
                starts[k].midpoint(starts[k + 1]),
                length,
                starts[k + 1] - starts[k],
            )
        } else {
            (
                starts[k].midpoint(starts[k + 1]),
                length / 2.,
                starts[k + 1] - starts[k],
                length,
            )
        };
        if separated {
            if sideways {
                c.h -= PAD;
            } else {
                c.w -= PAD;
            }
        }
        c.pad_top = header;
    }
}

fn lane_bands(
    nodes: &[CNode],
    edges: &[CEdge],
    bands: &Bands,
    sideways: bool,
    separated: bool,
) -> (Vec<f64>, f64, f64) {
    let count = bands.lanes.len().max(1);
    // horizontal titles require their width along the flow instead.
    let mut breadth: Vec<_> = bands
        .lanes
        .iter()
        .map(|&i| {
            if sideways {
                PAD * 2.
            } else {
                nodes[i].min_w.max(PAD * 2.)
            }
        })
        .collect();
    breadth.resize(count, PAD * 2.);
    let header = bands
        .lanes
        .iter()
        .map(|&i| nodes[i].pad_top)
        .fold(34., f64::max);
    let tracks = bands
        .channels
        .iter()
        .flatten()
        .copied()
        .max()
        .map_or(0, |k| k + 1);
    let margin = PAD + PITCH * number(tracks);
    for (b, &used) in breadth.iter_mut().zip(&bands.lane_width) {
        *b = b.max(used + 2. * margin);
    }
    let label_cross = edges
        .iter()
        .map(|e| if sideways { e.label_h } else { e.label_w })
        .fold(0., f64::max);
    // a return label lies between a centered step and a gutter, not at the
    // lane center. Twice its breadth keeps the whole label inside the lane.
    let label_cross = label_cross * if tracks == 0 { 1. } else { 2. };
    for b in &mut breadth {
        // empty lanes and long labels still need a visible, contained band.
        *b = b.max(label_cross.max(40.) + 2. * margin);
    }
    let mut starts = vec![0.; count + 1];
    for k in 0..count {
        starts[k + 1] = starts[k]
            + breadth[k]
            + if sideways { header } else { 0. }
            + if separated { PAD } else { 0. };
    }
    (starts, header, margin)
}

#[allow(clippy::too_many_arguments)]
fn place_row(
    nodes: &mut [CNode],
    row: &[usize],
    bands: &Bands,
    starts: &[f64],
    margin: f64,
    header: f64,
    sideways: bool,
    along: f64,
    sep: f64,
    used: &mut [f64],
    cursor: &mut [f64],
) {
    bands.row_usage(nodes, row, sideways, sep, used);
    for &i in row {
        let slot = bands.slots[i];
        let lane = bands.lane_of[i];
        let head = if sideways { header } else { 0. };
        let base = (starts[lane] + head)
            .midpoint(starts[lane + 1] - bands.lane_width[lane] + sep)
            .max(starts[lane] + head + margin);
        cursor[slot] = base + bands.slot_offset[slot] + (bands.slot_width[slot] - used[slot]) / 2.;
    }
    for &i in row {
        let slot = bands.slots[i];
        let cross = if sideways { nodes[i].h } else { nodes[i].w };
        let center = cursor[slot] + bands.depth[i] + cross / 2.;
        (nodes[i].x, nodes[i].y) = if sideways {
            (along, center)
        } else {
            (center, along)
        };
        if nodes[i].is_group {
            nodes[i].w = nodes[i].w.max(nodes[i].min_w).max(60.);
            nodes[i].h = nodes[i].h.max(nodes[i].pad_top + PAD);
        }
        cursor[slot] += cross + 2. * bands.depth[i] + sep;
    }
}

fn inner_groups(nodes: &mut [CNode]) {
    // references can nest an earlier declaration in a later group, so source
    // order alone cannot determine the order of wrapping.
    let mut inner: Vec<_> = (0..nodes.len())
        .filter(|&i| nodes[i].is_group && nodes[i].parent.is_some())
        .collect();
    inner.sort_by_key(|&i| std::cmp::Reverse(ancestry(nodes, i)));
    for i in inner {
        let mut bounds: Option<(f64, f64, f64, f64)> = None;
        for c in nodes.iter().filter(|c| c.parent == Some(i)) {
            let b = (
                c.x - c.w / 2.,
                c.y - c.h / 2.,
                c.x + c.w / 2.,
                c.y + c.h / 2.,
            );
            bounds = Some(bounds.map_or(b, |a| {
                (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3))
            }));
        }
        if let Some((left, top, right, bottom)) = bounds {
            let c = &mut nodes[i];
            c.w = (right - left + 2. * c.pad_x).max(c.min_w);
            c.h = bottom - top + c.pad_top + c.pad_bottom;
            c.x = left.midpoint(right);
            c.y = (top - c.pad_top + bottom + c.pad_bottom) / 2.;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn routes(
    nodes: &[CNode],
    edges: &mut [CEdge],
    bands: &Bands,
    top: &[f64],
    bottom: &[f64],
    starts: &[f64],
    header: f64,
    dir: Dir,
    length: f64,
) {
    let sideways = !dir.vertical();
    let project = |cross: f64, along: f64| {
        let along = match dir {
            Dir::RightLeft => length - along,
            Dir::BottomTop => length + header - along,
            _ => along,
        };
        if sideways {
            RoutePoint {
                x: along,
                y: cross,
                axis: 1,
            }
        } else {
            RoutePoint {
                x: cross,
                y: along,
                axis: 0,
            }
        }
    };
    let mut track = bottom.to_vec();
    for (k, e) in edges.iter_mut().enumerate() {
        if e.src == e.dst {
            continue;
        }
        let (a, b) = (&nodes[e.src], &nodes[e.dst]);
        if a.is_group || b.is_group || track.is_empty() {
            e.route = vec![border(a, b), border(b, a)];
            e.label_x = e.route[0].x.midpoint(e.route[1].x);
            e.label_y = e.route[0].y.midpoint(e.route[1].y);
            continue;
        }
        let cross_a = if sideways { a.y } else { a.x };
        let cross_b = if sideways { b.y } else { b.x };
        let r = bands.rank[e.src];
        let label_depth = if sideways { e.label_w } else { e.label_h };
        track[r] += 10. + label_depth / 2.;
        let handoff = track[r];
        track[r] += label_depth / 2. + 10.;
        let dest_lane = bands.lane_of[e.dst];
        let gutter =
            starts[dest_lane + 1] - PAD / 2. - PITCH * number(bands.channels[k].unwrap_or(0));
        let entry = top[bands.rank[e.dst]] - 8.;
        let start = border(
            a,
            &CNode {
                x: project(cross_a, handoff).x,
                y: project(cross_a, handoff).y,
                ..CNode::new(0., 0.)
            },
        );
        let end = border(
            b,
            &CNode {
                x: project(cross_b, entry).x,
                y: project(cross_b, entry).y,
                ..CNode::new(0., 0.)
            },
        );
        e.route = vec![
            start,
            project(cross_a, handoff),
            project(gutter, handoff),
            project(gutter, entry),
            project(cross_b, entry),
            end,
        ];
        let direct = bands.channels[k].is_none();
        let center_cross = if direct {
            e.route = vec![
                start,
                project(cross_a, handoff),
                project(cross_b, handoff),
                end,
            ];
            cross_a.midpoint(cross_b)
        } else {
            cross_a.midpoint(gutter)
        };
        e.route
            .dedup_by(|a, b| (a.x - b.x).abs() < 0.01 && (a.y - b.y).abs() < 0.01);
        e.route = corners(&e.route);
        let center = project(center_cross, handoff);
        e.label_x = center.x;
        e.label_y = center.y;
    }
}

fn border(a: &CNode, b: &CNode) -> RoutePoint {
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let (hw, hh) = ((a.w / 2.).max(0.5), (a.h / 2.).max(0.5));
    // a relation to a contained group still leaves through its nearest side.
    if dx.abs() < hw && dy.abs() < hh {
        return if hw - dx.abs() < hh - dy.abs() {
            RoutePoint {
                x: a.x + if dx < 0. { -hw } else { hw },
                y: b.y,
                axis: 1,
            }
        } else {
            RoutePoint {
                x: b.x,
                y: a.y + if dy < 0. { -hh } else { hh },
                axis: 0,
            }
        };
    }
    let scale = (hw / dx.abs().max(0.001)).min(hh / dy.abs().max(0.001));
    RoutePoint {
        x: a.x + dx * scale,
        y: a.y + dy * scale,
        axis: u8::from(dx.abs() > dy.abs()),
    }
}

fn number(n: usize) -> f64 {
    f64::from(u32::try_from(n).expect("input limits fit u32"))
}

// keep the shared route renderer's rounding local to each corner, rather
// than letting one curve consume a whole edge-label segment.
fn corners(points: &[RoutePoint]) -> Vec<RoutePoint> {
    let mut out = Vec::with_capacity(points.len() * 3);
    for (k, &p) in points.iter().enumerate() {
        if k > 0 && k + 1 < points.len() {
            out.push(near(p, points[k - 1]));
            out.push(p);
            out.push(near(p, points[k + 1]));
        } else {
            out.push(p);
        }
    }
    out
}

fn near(a: RoutePoint, b: RoutePoint) -> RoutePoint {
    let distance = (b.x - a.x).hypot(b.y - a.y);
    let scale = (12. / distance).min(0.3);
    RoutePoint {
        x: a.x + (b.x - a.x) * scale,
        y: a.y + (b.y - a.y) * scale,
        axis: a.axis,
    }
}

fn ancestry(nodes: &[CNode], i: usize) -> usize {
    let mut parent = nodes[i].parent;
    let mut depth = 0;
    while let Some(p) = parent {
        if depth >= nodes.len() {
            break;
        }
        depth += 1;
        parent = nodes[p].parent;
    }
    depth
}

// adjacent steps need only a direct handoff. Other relations each get one
// channel in their destination lane; unrelated lanes need not reserve it.
fn channels(
    nodes: &[CNode],
    edges: &[CEdge],
    rank: &[usize],
    lane_of: &[usize],
) -> Vec<Option<usize>> {
    let mut seen = HashSet::new();
    let mut counts = vec![0; nodes.len()];
    edges
        .iter()
        .map(|e| {
            if e.src == e.dst || nodes[e.src].is_group || nodes[e.dst].is_group {
                return None;
            }
            if rank[e.dst] == rank[e.src] + 1 && seen.insert((e.src, e.dst)) {
                return None;
            }
            let lane = lane_of[e.dst];
            let slot = counts[lane];
            counts[lane] += 1;
            Some(slot)
        })
        .collect()
}

fn ownership_path(nodes: &[CNode], mut i: usize) -> Vec<usize> {
    let mut path = vec![i];
    while let Some(parent) = nodes[i].parent {
        path.push(parent);
        i = parent;
    }
    path.reverse();
    path
}
