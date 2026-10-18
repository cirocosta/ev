//! Layered (Sugiyama-style) layout of one flat graph. Ranks run down the
//! y axis; callers rotate the result for other directions.
//!
//! Ported from Pele's `src/layout/layered.ts` (MIT, see NOTICE). The
//! port keeps Pele's structure and numbers so that the two lay out the
//! same graph the same way; the comments that explain the aims are
//! Pele's, shortened.
//!
//! What the layout of edges aims for, most important first:
//!
//! 1. Lines can be told apart: ends on one side of a node have places
//!    of their own (`spread`), and curves that would pass close turn at
//!    levels of their own (`assign_tracks`).
//! 2. Lines cross as little as the order of the nodes allows
//!    (`reduce_crossings`).
//! 3. An edge runs straight if it can, else in one curve (`align_labels`,
//!    `straighten`, `settle`, `snap`).
//! 4. An edge meets the middle of a side unless the aims above say
//!    otherwise (`settle`).
//! 5. The drawing is balanced: a label sits midway along its line.
//! 6. Nodes keep the order they were written in where nothing else
//!    decides.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::float_cmp,
    clippy::many_single_char_names,
    clippy::similar_names,
    clippy::too_many_lines,
    clippy::needless_range_loop
)] // a numeric port of typed-array code: indices and floats mix freely

use super::tracks::{Pieces, assign_tracks};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Node,
    Dummy,
    Label,
    StartPort,
    EndPort,
}

#[derive(Debug, Clone)]
pub struct LNode {
    pub w: f64,
    pub h: f64,
    pub kind: Kind,
    pub pin: i32,
    /// How much of the side that edges meet may be shared out between
    /// them; 0 keeps them all at its middle.
    pub span: f64,
    pub x: f64,
    pub y: f64,
    pub rank: i32,
}

impl LNode {
    pub fn new(w: f64, h: f64, kind: Kind) -> Self {
        Self {
            w,
            h,
            kind,
            pin: 0,
            span: 0.,
            x: 0.,
            y: 0.,
            rank: 0,
        }
    }
}

#[derive(Debug, Clone)]
pub struct LEdge {
    pub tail: usize,
    pub head: usize,
    pub minlen: i32,
    pub label_w: f64,
    pub label_h: f64,
    pub tail_dx: f64,
    pub head_dx: f64,
    /// An end held where its offset puts it, which takes no part in
    /// sharing out a node's side.
    pub tail_fixed: bool,
    pub head_fixed: bool,
    pub reversed: bool,
    /// x, y pairs from the tail to the head.
    pub points: Vec<f64>,
    pub label_x: f64,
    pub label_y: f64,
}

impl LEdge {
    pub fn new(tail: usize, head: usize, minlen: i32) -> Self {
        Self {
            tail,
            head,
            minlen,
            label_w: 0.,
            label_h: 0.,
            tail_dx: 0.,
            head_dx: 0.,
            tail_fixed: false,
            head_fixed: false,
            reversed: false,
            points: Vec::new(),
            label_x: 0.,
            label_y: 0.,
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Options {
    pub node_sep: f64,
    pub edge_sep: f64,
    pub rank_sep: f64,
    pub port_sep: f64,
    /// Route edges at right angles, each on a track of its own.
    pub tracks: bool,
    /// Draw every edge straight from point to point.
    pub straight: bool,
    /// The caller sets the ends on one side of a node apart itself.
    pub apart: bool,
    /// The room that the marker at the head of an edge takes.
    pub head_room: f64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Size {
    pub width: f64,
    pub height: f64,
}

/// Past this many bends, the longest edges are drawn as one direct
/// curve instead.
pub const MAX_DUMMIES: usize = 20_000;
const PORT_PITCH: f64 = 16.;
const MIN_PITCH: f64 = 8.;
const MIN_SLOPE: f64 = 0.125;
const MAX_GAP: f64 = 3.;
const TRACK_MARGIN: f64 = 18.;
const TRACK_PITCH: f64 = 10.;
const TRACK_SPREAD: f64 = 14.;
pub(super) const LEVEL_WIDE: f64 = 2.;
const LEVEL_MARGIN: f64 = 28.;
const LEVEL_PITCH: f64 = 12.;
pub(super) const IN_LINE: f64 = 0.5;
const SNAP: f64 = 12.;
const LEAN_CLEAR: f64 = 40.;

/// What a segment's end is to the node it meets.
pub(super) const HELD: u8 = 0;
const LEAVES: u8 = 1;
const ARRIVES: u8 = 2;

const NONE: usize = usize::MAX;

fn is_dummy(kind: Kind) -> bool {
    matches!(kind, Kind::Dummy | Kind::Label)
}

/// How far along the flow the handles of a plain S reach, as a share of
/// the way it travels along it.
pub fn ease(across: f64, along: f64) -> f64 {
    let across = if across == 0. { 1. } else { across.abs() };
    (4. * along.abs() / across).clamp(0.25, 0.5)
}

pub(super) struct Graph {
    pub n: usize,
    pub real: usize,
    pub max_rank: usize,
    pub w: Vec<f64>,
    pub kind: Vec<Kind>,
    pub rank: Vec<usize>,
    pub ef: Vec<usize>,
    pub et: Vec<usize>,
    pub efd: Vec<f64>,
    pub etd: Vec<f64>,
    pub succ_start: Vec<usize>,
    pub succ_e: Vec<usize>,
    pub pred_start: Vec<usize>,
    pub pred_e: Vec<usize>,
    pub layer_start: Vec<usize>,
    pub order: Vec<usize>,
    pub pos: Vec<usize>,
    pub offsets: bool,
}

impl Graph {
    fn set_positions(&mut self) {
        for r in 0..=self.max_rank {
            let s = self.layer_start[r];
            for i in s..self.layer_start[r + 1] {
                self.pos[self.order[i]] = i - s;
            }
        }
    }

    fn first_pred(&self, v: usize) -> usize {
        self.pred_e[self.pred_start[v]]
    }

    fn first_succ(&self, v: usize) -> usize {
        self.succ_e[self.succ_start[v]]
    }
}

/// Lays out `nodes` and `edges`, writing positions into both.
pub fn layered(nodes: &mut [LNode], edges: &mut [LEdge], opt: &Options) -> Size {
    let real = nodes.len();
    if real == 0 {
        return Size::default();
    }
    let m = edges.len();

    // every edge gets a middle rank of its own when labels or parallel
    // edges need the room.
    let mut step = 1;
    let mut seen = std::collections::HashSet::new();
    for e in edges.iter() {
        let key = (e.tail.min(e.head), e.tail.max(e.head));
        if e.label_w > 0. || !seen.insert(key) {
            step = 2;
            break;
        }
    }

    orient(nodes, edges);
    rank(nodes, edges, step);

    let mut span = vec![0usize; m];
    let mut dummies = 0usize;
    for (ei, e) in edges.iter().enumerate() {
        span[ei] = nodes[e.head].rank.abs_diff(nodes[e.tail].rank) as usize;
        if span[ei] > 1 {
            dummies += span[ei] - 1;
        }
    }
    let mut direct = vec![false; m];
    if dummies > MAX_DUMMIES {
        let mut longest: Vec<usize> = (0..m).filter(|&ei| span[ei] > 1).collect();
        longest.sort_by(|&a, &b| span[b].cmp(&span[a]).then(a.cmp(&b)));
        for ei in longest {
            if dummies <= MAX_DUMMIES {
                break;
            }
            direct[ei] = true;
            dummies -= span[ei] - 1;
        }
    }

    let n = real + dummies;
    let mut w = vec![0.; n];
    let mut h = vec![0.; n];
    let mut kind = vec![Kind::Dummy; n];
    let mut rank_of = vec![0usize; n];
    let mut max_rank = 0usize;
    for (i, node) in nodes.iter().enumerate() {
        w[i] = node.w;
        h[i] = node.h;
        kind[i] = node.kind;
        rank_of[i] = node.rank as usize;
        max_rank = max_rank.max(rank_of[i]);
    }

    // the graph that gets ordered and positioned: every edge cut into
    // rank-to-rank segments.
    let segments: usize = (0..m).filter(|&ei| !direct[ei]).map(|ei| span[ei]).sum();
    let mut ef = vec![0usize; segments];
    let mut et = vec![0usize; segments];
    let mut efd = vec![0.; segments];
    let mut etd = vec![0.; segments];
    let mut first_dummy = vec![NONE; m];
    // which way the edges with a label in each rank head: 1 down, 2 up.
    let mut heads = vec![0u8; max_rank + 1];
    let mut label_node = vec![NONE; m];
    let spans = nodes.iter().any(|v| v.span > 0. && v.kind == Kind::Node);
    let mut efk = spans.then(|| vec![HELD; segments]);
    let mut etk = spans.then(|| vec![HELD; segments]);
    let mut first_seg = vec![NONE; m];
    let mut last_seg = vec![NONE; m];
    let mut offsets = false;
    {
        let mut next = real;
        let mut ce = 0usize;
        for ei in 0..m {
            if direct[ei] {
                continue;
            }
            let e = &edges[ei];
            let (a, b) = if e.reversed {
                (e.head, e.tail)
            } else {
                (e.tail, e.head)
            };
            let (a_dx, b_dx) = if e.reversed {
                (e.head_dx, e.tail_dx)
            } else {
                (e.tail_dx, e.head_dx)
            };
            if a_dx != 0. || b_dx != 0. {
                offsets = true;
            }
            let ra = rank_of[a] as i64;
            let rb = rank_of[b] as i64;
            let mut label_rank = -1i64;
            if e.label_w > 0. {
                // the label goes halfway along: in a rank of nodes the edge
                // passes, nearer its start, or in the rank between two
                // neighbouring ranks.
                label_rank = ra + ((rb - ra) >> 1);
                let shift = if e.reversed { 1 } else { -1 };
                if step == 2 && rb - ra >= 4 {
                    if label_rank & 1 == 1 {
                        label_rank += shift;
                    }
                } else if step == 2 && label_rank & 1 == 0 {
                    label_rank += shift;
                }
            }
            let mut prev = a;
            if rb - ra > 1 {
                first_dummy[ei] = next;
            }
            first_seg[ei] = ce;
            let tail_fixed = if e.reversed {
                e.head_fixed
            } else {
                e.tail_fixed
            };
            if let Some(efk) = efk.as_mut()
                && !tail_fixed
            {
                efk[ce] = if e.reversed { ARRIVES } else { LEAVES };
            }
            for r in ra + 1..rb {
                let d = next;
                next += 1;
                rank_of[d] = r as usize;
                if r == label_rank {
                    w[d] = e.label_w;
                    h[d] = e.label_h;
                    kind[d] = Kind::Label;
                    label_node[ei] = d;
                    heads[r as usize] |= if e.reversed { 2 } else { 1 };
                } else {
                    kind[d] = Kind::Dummy;
                }
                ef[ce] = prev;
                et[ce] = d;
                efd[ce] = if prev == a { a_dx } else { 0. };
                ce += 1;
                prev = d;
            }
            ef[ce] = prev;
            et[ce] = b;
            efd[ce] = if prev == a { a_dx } else { 0. };
            etd[ce] = b_dx;
            let head_fixed = if e.reversed {
                e.tail_fixed
            } else {
                e.head_fixed
            };
            if let Some(etk) = etk.as_mut()
                && !head_fixed
            {
                etk[ce] = if e.reversed { LEAVES } else { ARRIVES };
            }
            last_seg[ei] = ce;
            ce += 1;
        }
    }

    let mut succ_start = vec![0usize; n + 1];
    let mut pred_start = vec![0usize; n + 1];
    for e in 0..segments {
        succ_start[ef[e] + 1] += 1;
        pred_start[et[e] + 1] += 1;
    }
    for i in 0..n {
        succ_start[i + 1] += succ_start[i];
        pred_start[i + 1] += pred_start[i];
    }
    let mut succ_e = vec![0usize; segments];
    let mut pred_e = vec![0usize; segments];
    {
        let mut sf = succ_start[..n].to_vec();
        let mut pf = pred_start[..n].to_vec();
        for e in 0..segments {
            succ_e[sf[ef[e]]] = e;
            sf[ef[e]] += 1;
            pred_e[pf[et[e]]] = e;
            pf[et[e]] += 1;
        }
    }

    let mut layer_start = vec![0usize; max_rank + 2];
    for &r in &rank_of {
        layer_start[r + 1] += 1;
    }
    for r in 0..=max_rank {
        layer_start[r + 1] += layer_start[r];
    }
    let mut order = vec![0usize; n];

    // initial order: depth-first from the top so that subtrees start out
    // contiguous.
    {
        let mut by_rank = vec![0usize; n];
        let mut fill = layer_start[..=max_rank].to_vec();
        for i in 0..n {
            by_rank[fill[rank_of[i]]] = i;
            fill[rank_of[i]] += 1;
        }
        fill.copy_from_slice(&layer_start[..=max_rank]);
        let mut visited = vec![false; n];
        let mut stack = Vec::new();
        for k in 0..n {
            if visited[by_rank[k]] {
                continue;
            }
            stack.push(by_rank[k]);
            while let Some(v) = stack.pop() {
                if visited[v] {
                    continue;
                }
                visited[v] = true;
                order[fill[rank_of[v]]] = v;
                fill[rank_of[v]] += 1;
                for j in (succ_start[v]..succ_start[v + 1]).rev() {
                    let to = et[succ_e[j]];
                    if !visited[to] {
                        stack.push(to);
                    }
                }
            }
        }
    }

    if nodes.iter().any(|v| v.pin != 0) {
        for r in 0..=max_rank {
            let layer = &mut order[layer_start[r]..layer_start[r + 1]];
            let pin_of = |v: usize| if v < real { nodes[v].pin } else { 0 };
            // a stable sort keeps the order within each pin.
            layer.sort_by_key(|&v| pin_of(v));
        }
    }

    let mut g = Graph {
        n,
        real,
        max_rank,
        w,
        kind,
        rank: rank_of,
        ef,
        et,
        efd,
        etd,
        succ_start,
        succ_e,
        pred_start,
        pred_e,
        layer_start,
        order,
        pos: vec![0; n],
        offsets,
    };
    g.set_positions();

    if segments > 0 && max_rank > 0 {
        super::crossings::reduce_crossings(&mut g, nodes);
        g.set_positions();
    }

    if let (Some(efk), Some(etk)) = (&efk, &etk) {
        spread(&mut g, nodes, efk, etk);
    }

    let mut xs = super::position::position(&mut g, opt);

    let empty = empty_ranks(&g);
    if let (Some(efk), Some(etk)) = (&efk, &etk) {
        let free = free_ends(&g, efk, etk);
        align_labels(&g, nodes, &mut xs, &free, opt, empty.as_deref());
        settle(&mut g, nodes, &xs, efk, etk, &free, empty.as_deref());
        snap(&g, &mut xs, empty.as_deref(), opt);
        for ei in 0..m {
            if direct[ei] {
                continue;
            }
            let a_dx = g.efd[first_seg[ei]];
            let b_dx = g.etd[last_seg[ei]];
            let e = &mut edges[ei];
            e.tail_dx = if e.reversed { b_dx } else { a_dx };
            e.head_dx = if e.reversed { a_dx } else { b_dx };
        }
    }
    // the kinds are no longer needed past this point, except to say
    // whether ends spread.
    let spreads = efk.is_some();
    drop(efk.take());
    drop(etk.take());

    // a rank that holds nothing but bends is there only because some
    // other edge has a label or a twin; its bends move onto the line
    // between their ends, and those that get there leave the route.
    let mut on_line = vec![false; n];
    if let Some(empty) = &empty
        && !opt.tracks
    {
        let sep = if opt.apart { 0. } else { opt.edge_sep };
        straighten(&g, &mut xs, empty, &first_dummy, &span, sep, &mut on_line);
    }
    if !opt.tracks {
        past_labels(&g, &mut xs, &first_dummy, &span, opt.edge_sep, &mut on_line);
    }

    let mut piece_start = vec![0usize; m + 1];
    let mut pieces = (opt.tracks || (spreads && !opt.straight)).then(Pieces::default);
    let mut track_count = vec![0i32; max_rank + 1];
    if let Some(pieces) = pieces.as_mut() {
        for ei in 0..m {
            piece_start[ei] = pieces.from.len();
            if direct[ei] {
                continue;
            }
            let d0 = first_dummy[ei];
            let bends = if d0 == NONE {
                0..0
            } else {
                d0..d0 + span[ei] - 1
            };
            // an edge that keeps a bend to stay clear of its twin is drawn
            // through the bend, as it is; so is one with a bend left out in a
            // rank of labels.
            let twin = bends.clone().any(|d| {
                let bare = empty.as_ref().is_some_and(|e| e[g.rank[d]]);
                !opt.tracks && bare != on_line[d]
            });
            if twin {
                continue;
            }
            let fs = first_seg[ei];
            let mut x = xs[g.ef[fs]] + g.efd[fs];
            let mut rank = g.rank[g.ef[fs]];
            for d in bends {
                if empty.as_ref().is_some_and(|e| e[g.rank[d]]) {
                    continue;
                }
                pieces.push(x, xs[d], rank, Some(d));
                x = xs[d];
                rank = g.rank[d];
            }
            let ls = last_seg[ei];
            pieces.push(x, xs[g.et[ls]] + g.etd[ls], rank, None);
        }
        piece_start[m] = pieces.from.len();
    }

    // ranks that hold only border ports or their pass-through dummies need
    // little room of their own.
    let port_only = |r: usize, want: Kind| {
        let mut found = false;
        for i in g.layer_start[r]..g.layer_start[r + 1] {
            let k = g.kind[g.order[i]];
            if k == want {
                found = true;
            } else if k != Kind::Dummy {
                return false;
            }
        }
        found
    };
    let start_ranks = if port_only(0, Kind::StartPort) {
        step as usize
    } else {
        0
    };
    let end_ranks = if port_only(max_rank, Kind::EndPort) {
        step as usize
    } else {
        0
    };
    // the longest way across any edge travels in the gap below each rank.
    let mut run = vec![0.; max_rank + 1];
    for e in 0..segments {
        let across = (xs[g.ef[e]] + g.efd[e] - xs[g.et[e]] - g.etd[e]).abs();
        let r = g.rank[g.ef[e]];
        if across > run[r] {
            run[r] = across;
        }
    }
    let mut band_top = vec![0.; max_rank + 1];
    let mut band_bottom = vec![0.; max_rank + 1];
    let stepf = f64::from(step);
    let usual = |r: usize| {
        let sep = if r < start_ranks || r + end_ranks >= max_rank && end_ranks > 0 {
            opt.port_sep
        } else {
            opt.rank_sep
        };
        sep / stepf
    };
    let mut gap_under = vec![0.; max_rank + 1];
    for r in 0..max_rank {
        gap_under[r] = if pieces.is_some() {
            usual(r)
        } else {
            usual(r).max((MAX_GAP * opt.rank_sep / stepf).min(run[r] * MIN_SLOPE))
        };
    }
    // a rank between two ranks of nodes, which holds labels and bends only.
    let mut between = vec![true; max_rank + 1];
    for i in 0..real {
        between[g.rank[i]] = false;
    }
    for r in 1..max_rank {
        if opt.tracks || !between[r] || (heads[r] != 1 && heads[r] != 2) {
            continue;
        }
        let down = heads[r] == 1;
        let shift = (opt.head_room / 2.).min(gap_under[if down { r - 1 } else { r }] / 2.);
        gap_under[r - 1] += if down { -shift } else { shift };
        gap_under[r] += if down { shift } else { -shift };
    }
    let margin = if opt.tracks {
        TRACK_MARGIN
    } else {
        LEVEL_MARGIN
    };
    let least_pitch = if opt.tracks { TRACK_PITCH } else { LEVEL_PITCH };
    let most_pitch = if opt.tracks {
        TRACK_SPREAD
    } else {
        LEVEL_PITCH
    };
    let mut below = vec![0usize; max_rank + 1];
    if let Some(pieces) = pieces.as_mut() {
        let is_empty = |r: usize| empty.as_ref().is_some_and(|e| e[r]);
        let mut room = vec![0.; max_rank + 1];
        for r in 0..max_rank {
            if is_empty(r) {
                continue;
            }
            let mut next = r + 1;
            room[r] = gap_under[r];
            while next < max_rank && is_empty(next) {
                room[r] += gap_under[next];
                next += 1;
            }
            below[r] = next;
        }
        for k in 0..pieces.from.len() {
            let wide = (pieces.from[k] - pieces.to[k]).abs() > LEVEL_WIDE * room[pieces.rank[k]];
            pieces.wide.push(wide);
        }
        let mut tall = vec![0.; max_rank + 1];
        assign_tracks(pieces, &mut track_count, !opt.tracks, &room, &mut tall);
        for r in 0..max_rank {
            if track_count[r] > 0 {
                gap_under[r] +=
                    (2. * margin + f64::from(track_count[r] - 1) * least_pitch - room[r]).max(0.);
            } else if tall[r] > 0. {
                gap_under[r] += ((MAX_GAP * opt.rank_sep).min(tall[r]) - room[r]).max(0.);
            }
        }
    }
    let mut y = 0.;
    for r in 0..=max_rank {
        let mut tallest: f64 = 0.;
        for i in g.layer_start[r]..g.layer_start[r + 1] {
            tallest = tallest.max(h[g.order[i]]);
        }
        band_top[r] = y;
        band_bottom[r] = y + tallest;
        y += tallest + gap_under[r];
    }
    let height = y;
    // the part of its rank an edge runs straight through at a bend: a bare
    // bend beside labels keeps to the middle half.
    let inset = |d: usize| {
        if g.kind[d] == Kind::Dummy && between[g.rank[d]] && !opt.tracks {
            (band_bottom[g.rank[d]] - band_top[g.rank[d]]) / 4.
        } else {
            0.
        }
    };
    let track_y = |pieces: &Pieces, piece: usize, on_track: i32| {
        let r = pieces.rank[piece];
        let top = band_bottom[r];
        let bottom = band_top[below[r]];
        let count = if opt.tracks {
            track_count[r]
        } else {
            pieces.levels[piece]
        };
        let pitch = if count > 1 {
            most_pitch.min((bottom - top - 2. * margin) / f64::from(count - 1))
        } else {
            0.
        };
        f64::midpoint(top, bottom) + (f64::from(on_track) - f64::from(count - 1) / 2.) * pitch
    };

    let mut min_x = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    for i in 0..n {
        let half = g.w[i] / 2.;
        min_x = min_x.min(xs[i] - half);
        max_x = max_x.max(xs[i] + half);
    }
    // where edges spread, a rank whose nodes only send edges stands on one
    // line and one whose nodes only receive hangs from one.
    let mut arrives = vec![false; max_rank + 1];
    let mut leaves = vec![false; max_rank + 1];
    for i in 0..real {
        if g.kind[i] != Kind::Node || !spreads {
            continue;
        }
        if g.pred_start[i + 1] > g.pred_start[i] {
            arrives[g.rank[i]] = true;
        }
        if g.succ_start[i + 1] > g.succ_start[i] {
            leaves[g.rank[i]] = true;
        }
    }
    for (i, node) in nodes.iter_mut().enumerate() {
        let r = node.rank as usize;
        node.x = xs[i] - min_x;
        node.y = if g.kind[i] == Kind::Node && leaves[r] && !arrives[r] {
            band_bottom[r] - node.h / 2.
        } else if g.kind[i] == Kind::Node && arrives[r] && !leaves[r] {
            band_top[r] + node.h / 2.
        } else {
            f64::midpoint(band_top[r], band_bottom[r])
        };
    }

    for ei in 0..m {
        let e = &edges[ei];
        let (first, last) = if e.reversed {
            (&nodes[e.head], &nodes[e.tail])
        } else {
            (&nodes[e.tail], &nodes[e.head])
        };
        let (first_dx, last_dx) = if e.reversed {
            (e.head_dx, e.tail_dx)
        } else {
            (e.tail_dx, e.head_dx)
        };
        let mut pts = vec![first.x + first_dx, first.y + first.h / 2.];
        let d0 = first_dummy[ei];
        if let Some(pieces) = pieces
            .as_ref()
            .filter(|_| piece_start[ei + 1] > piece_start[ei])
        {
            for k in piece_start[ei]..piece_start[ei + 1] {
                if pieces.track[k] >= 0 && (opt.tracks || pieces.wide[k]) {
                    let across = track_y(pieces, k, pieces.track[k]);
                    pts.extend([pieces.from[k] - min_x, across, pieces.to[k] - min_x, across]);
                } else if pieces.track[k] > 0 {
                    // a short piece among levels runs straight past the level
                    // before its own and turns in one S from there.
                    pts.extend([
                        pieces.from[k] - min_x,
                        track_y(pieces, k, pieces.track[k] - 1),
                    ]);
                }
                let Some(d) = pieces.lower[k] else { continue };
                let r = g.rank[d];
                pts.extend([xs[d] - min_x, band_top[r] + inset(d)]);
                if band_bottom[r] > band_top[r] {
                    pts.extend([xs[d] - min_x, band_bottom[r] - inset(d)]);
                }
            }
        } else if d0 != NONE {
            for d in d0..d0 + span[ei] - 1 {
                if on_line[d] {
                    continue;
                }
                let r = g.rank[d];
                pts.extend([xs[d] - min_x, band_top[r] + inset(d)]);
                if band_bottom[r] > band_top[r] {
                    pts.extend([xs[d] - min_x, band_bottom[r] - inset(d)]);
                }
            }
        }
        pts.extend([last.x + last_dx, last.y - last.h / 2.]);
        if e.reversed {
            let pairs = pts.len() / 2;
            for i in 0..pairs / 2 {
                let j = pairs - 1 - i;
                pts.swap(2 * i, 2 * j);
                pts.swap(2 * i + 1, 2 * j + 1);
            }
        }
        let (label_x, label_y) = if label_node[ei] == NONE {
            (
                f64::midpoint(pts[0], pts[pts.len() - 2]),
                f64::midpoint(pts[1], pts[pts.len() - 1]),
            )
        } else {
            let ln = label_node[ei];
            (
                xs[ln] - min_x,
                f64::midpoint(band_top[g.rank[ln]], band_bottom[g.rank[ln]]),
            )
        };
        let e = &mut edges[ei];
        e.points = pts;
        if label_node[ei] != NONE || e.label_w > 0. {
            e.label_x = label_x;
            e.label_y = label_y;
        }
    }

    Size {
        width: max_x - min_x,
        height,
    }
}

/// Reverses the edges that close a cycle, found by depth-first search in
/// declaration order.
pub fn orient(nodes: &[LNode], edges: &mut [LEdge]) {
    let n = nodes.len();
    let m = edges.len();
    let mut start = vec![0usize; n + 1];
    for e in edges.iter_mut() {
        e.reversed = nodes[e.head].kind == Kind::StartPort || nodes[e.tail].kind == Kind::EndPort;
        if !e.reversed {
            start[e.tail + 1] += 1;
        }
    }
    for i in 0..n {
        start[i + 1] += start[i];
    }
    let mut out = vec![0usize; start[n]];
    {
        let mut fill = start[..n].to_vec();
        for i in 0..m {
            if !edges[i].reversed {
                out[fill[edges[i].tail]] = i;
                fill[edges[i].tail] += 1;
            }
        }
    }
    let mut state = vec![0u8; n];
    let mut cursor = start[..n].to_vec();
    let mut stack = Vec::new();
    for root in 0..n {
        if state[root] != 0 {
            continue;
        }
        stack.push(root);
        state[root] = 1;
        while let Some(&v) = stack.last() {
            if cursor[v] < start[v + 1] {
                let ei = out[cursor[v]];
                cursor[v] += 1;
                let to = edges[ei].head;
                if state[to] == 1 {
                    edges[ei].reversed = true;
                } else if state[to] == 0 {
                    state[to] = 1;
                    stack.push(to);
                }
            } else {
                state[v] = 2;
                stack.pop();
            }
        }
    }
}

/// Longest-path ranking, then each node pulled toward the side with more
/// edges.
pub fn rank(nodes: &mut [LNode], edges: &[LEdge], step: i32) {
    let n = nodes.len();
    let m = edges.len();
    let mut from = vec![0usize; m];
    let mut to = vec![0usize; m];
    let mut len = vec![0i32; m];
    let mut out_start = vec![0usize; n + 1];
    let mut in_start = vec![0usize; n + 1];
    for (i, e) in edges.iter().enumerate() {
        let (a, b) = if e.reversed {
            (e.head, e.tail)
        } else {
            (e.tail, e.head)
        };
        from[i] = a;
        to[i] = b;
        len[i] = e.minlen.max(1) * step;
        out_start[a + 1] += 1;
        in_start[b + 1] += 1;
    }
    for i in 0..n {
        out_start[i + 1] += out_start[i];
        in_start[i + 1] += in_start[i];
    }
    let mut out_e = vec![0usize; m];
    let mut in_e = vec![0usize; m];
    {
        let mut of = out_start[..n].to_vec();
        let mut inf = in_start[..n].to_vec();
        for i in 0..m {
            out_e[of[from[i]]] = i;
            of[from[i]] += 1;
            in_e[inf[to[i]]] = i;
            inf[to[i]] += 1;
        }
    }

    let mut r = vec![0i32; n];
    let mut indeg: Vec<usize> = (0..n).map(|i| in_start[i + 1] - in_start[i]).collect();
    let mut topo = Vec::with_capacity(n);
    for i in 0..n {
        if indeg[i] == 0 {
            topo.push(i);
        }
    }
    let mut q = 0;
    while q < topo.len() {
        let v = topo[q];
        q += 1;
        for k in out_start[v]..out_start[v + 1] {
            let ei = out_e[k];
            let wv = to[ei];
            if r[v] + len[ei] > r[wv] {
                r[wv] = r[v] + len[ei];
            }
            indeg[wv] -= 1;
            if indeg[wv] == 0 {
                topo.push(wv);
            }
        }
    }

    // longest-path ranking leaves loosely attached nodes far from their
    // neighbours: move each toward the side that has more edges.
    for _ in 0..8 {
        let mut changed = false;
        for &v in topo.iter().rev() {
            let ins = in_start[v + 1] - in_start[v];
            let outs = out_start[v + 1] - out_start[v];
            if ins == 0 && outs == 0 {
                continue;
            }
            let mut lo = i32::MIN;
            let mut hi = i32::MAX;
            for k in in_start[v]..in_start[v + 1] {
                let ei = in_e[k];
                lo = lo.max(r[from[ei]] + len[ei]);
            }
            for k in out_start[v]..out_start[v + 1] {
                let ei = out_e[k];
                hi = hi.min(r[to[ei]] - len[ei]);
            }
            let mut next = r[v];
            if outs > ins && hi != i32::MAX {
                next = hi;
            } else if ins > outs && lo != i32::MIN {
                next = lo;
            }
            if next != r[v] {
                r[v] = next;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    let mut min = i32::MAX;
    let mut max = i32::MIN;
    let mut start_ports = false;
    for (i, node) in nodes.iter().enumerate() {
        if node.kind == Kind::StartPort {
            start_ports = true;
        }
        if matches!(node.kind, Kind::StartPort | Kind::EndPort) {
            continue;
        }
        min = min.min(r[i]);
        max = max.max(r[i]);
    }
    if min == i32::MAX {
        min = 0;
        max = 0;
    }
    for (i, node) in nodes.iter().enumerate() {
        match node.kind {
            Kind::StartPort => r[i] = min - step,
            Kind::EndPort => r[i] = max + step,
            _ => {}
        }
    }
    if start_ports {
        min -= step;
    }
    for (i, node) in nodes.iter_mut().enumerate() {
        node.rank = r[i] - min;
    }
}

/// The ends of edges that may move along one side of a node (0 the side
/// its edges arrive at, 1 the other), in the order of the nodes at their
/// other ends. `room` receives the least distance between each end and
/// the one before it; the result is their sum.
fn side_ends(
    g: &Graph,
    v: usize,
    side: usize,
    span: f64,
    kinds: &[u8],
    ids: &mut Vec<usize>,
    room: &mut Vec<f64>,
) -> f64 {
    let (start, list, other) = if side == 0 {
        (&g.pred_start, &g.pred_e, &g.ef)
    } else {
        (&g.succ_start, &g.succ_e, &g.et)
    };
    ids.clear();
    for k in start[v]..start[v + 1] {
        if kinds[list[k]] != HELD {
            ids.push(list[k]);
        }
    }
    if ids.len() < 2 {
        return 0.;
    }
    ids.sort_by(|&a, &b| g.pos[other[a]].cmp(&g.pos[other[b]]).then(a.cmp(&b)));
    let fill = |room: &mut Vec<f64>, share: &dyn Fn(bool, bool) -> f64| {
        let mut total = 0.;
        room.clear();
        room.resize(ids.len(), 0.);
        for k in 1..ids.len() {
            let same = kinds[ids[k]] == kinds[ids[k - 1]];
            room[k] = share(same && kinds[ids[k]] == LEAVES, same);
            total += room[k];
        }
        total
    };
    let mut total = fill(room, &|_, _| 1.);
    if span / total < MIN_PITCH {
        total = fill(room, &|leaves, _| if leaves { 0.5 } else { 1. });
    }
    if span / total < MIN_PITCH {
        total = fill(room, &|_, same| if same { 0. } else { 1. });
    }
    if total == 0. {
        return 0.;
    }
    let pitch = PORT_PITCH.min(span / total);
    for r in room.iter_mut().skip(1) {
        *r *= pitch;
    }
    total * pitch
}

/// Gives the edges that meet one side of a node places of their own along
/// it, around its middle.
fn spread(g: &mut Graph, nodes: &[LNode], efk: &[u8], etk: &[u8]) {
    let mut ids = Vec::new();
    let mut room = Vec::new();
    for v in 0..g.real {
        let span = nodes[v].span.min(g.w[v]);
        if span <= 0. || nodes[v].kind != Kind::Node {
            continue;
        }
        for side in 0..2 {
            let kinds = if side == 0 { etk } else { efk };
            let total = side_ends(g, v, side, span, kinds, &mut ids, &mut room);
            if total == 0. {
                continue;
            }
            let dx = if side == 0 { &mut g.etd } else { &mut g.efd };
            let mut at = -total / 2.;
            for k in 0..ids.len() {
                at += room[k];
                dx[ids[k]] = at;
            }
        }
    }
}

/// The segment that reaches the next point held in place, on the way up
/// from segment `e` (side 0) or down: past bends in ranks of bends only.
fn follow(g: &Graph, empty: Option<&[bool]>, mut e: usize, side: usize) -> usize {
    let Some(empty) = empty else { return e };
    for _ in 0..100_000 {
        let u = if side == 0 { g.ef[e] } else { g.et[e] };
        if g.kind[u] != Kind::Dummy || !empty[g.rank[u]] {
            break;
        }
        e = if side == 0 {
            g.first_pred(u)
        } else {
            g.first_succ(u)
        };
    }
    e
}

/// How many movable ends each node has on the side its edges arrive at
/// (0), and on the other (1).
fn free_ends(g: &Graph, efk: &[u8], etk: &[u8]) -> [Vec<i32>; 2] {
    let mut free = [vec![0i32; g.n], vec![0i32; g.n]];
    for e in 0..g.ef.len() {
        if etk[e] != HELD {
            free[0][g.et[e]] += 1;
        }
        if efk[e] != HELD {
            free[1][g.ef[e]] += 1;
        }
    }
    free
}

/// Brings the labels and bends of each edge into line with an end of
/// the edge, so that it runs straight from that end and turns once, at
/// the other.
fn align_labels(
    g: &Graph,
    nodes: &[LNode],
    xs: &mut [f64],
    free: &[Vec<i32>; 2],
    opt: &Options,
    empty: Option<&[bool]>,
) {
    let sep = opt.edge_sep;
    let placed = |v: usize| {
        g.kind[v] == Kind::Label
            || (g.kind[v] == Kind::Dummy && !empty.is_some_and(|e| e[g.rank[v]]))
    };
    let end = |xs: &[f64], e: usize, side: usize| -> (f64, i32) {
        let u = if side == 0 { g.ef[e] } else { g.et[e] };
        let x = if side == 0 {
            xs[u] + g.efd[e]
        } else {
            xs[u] + g.etd[e]
        };
        let count = if u < g.real && nodes[u].kind == Kind::Node {
            free[1 - side][u]
        } else {
            0
        };
        (x, count)
    };
    let room = |xs: &[f64], v: usize| -> (f64, f64) {
        let s = g.layer_start[g.rank[v]];
        let i = s + g.pos[v];
        let clear = |other: usize| {
            g.w[other] / 2.
                + g.w[v] / 2.
                + if g.kind[other] == Kind::Node {
                    opt.node_sep / 2. + sep / 2.
                } else if g.kind[other] == g.kind[v] {
                    sep
                } else {
                    sep / 2.
                }
        };
        let lo = if i > s {
            xs[g.order[i - 1]] + clear(g.order[i - 1])
        } else {
            f64::NEG_INFINITY
        };
        let hi = if i + 1 < g.layer_start[g.rank[v] + 1] {
            xs[g.order[i + 1]] - clear(g.order[i + 1])
        } else {
            f64::INFINITY
        };
        (lo, hi)
    };
    let choose = |x: f64, up: (f64, i32), down: (f64, i32), lo: f64, hi: f64| {
        let up_first = if up.1 == down.1 {
            (up.0 - x).abs() <= (down.0 - x).abs()
        } else {
            up.1 < down.1
        };
        let choices = if up_first {
            [up.0, down.0]
        } else {
            [down.0, up.0]
        };
        choices
            .iter()
            .copied()
            .find(|&c| c >= lo && c <= hi)
            .unwrap_or_else(|| choices[0].min(hi).max(lo))
    };
    let mut done = vec![false; g.n];
    let mut chain = Vec::new();
    for r in 1..g.max_rank {
        for i in g.layer_start[r]..g.layer_start[r + 1] {
            if !placed(g.order[i]) || done[g.order[i]] {
                continue;
            }
            // the edge's labels and bends from its first node to its last,
            // and the room they share.
            let mut top = g.order[i];
            while is_dummy(g.kind[g.ef[g.first_pred(top)]]) {
                top = g.ef[g.first_pred(top)];
            }
            let mut bottom = top;
            let mut lo = f64::NEG_INFINITY;
            let mut hi = f64::INFINITY;
            chain.clear();
            let mut d = top;
            while is_dummy(g.kind[d]) {
                bottom = d;
                if placed(d) {
                    done[d] = true;
                    chain.push(d);
                    let (least, most) = room(xs, d);
                    lo = lo.max(least);
                    hi = hi.min(most);
                }
                d = g.et[g.first_succ(d)];
            }
            if lo <= hi {
                let x = choose(
                    xs[chain[0]],
                    end(xs, g.first_pred(top), 0),
                    end(xs, g.first_succ(bottom), 1),
                    lo,
                    hi,
                );
                for &d in &chain {
                    xs[d] = x;
                }
                continue;
            }
            for &d in &chain {
                let (least, most) = room(xs, d);
                if least > most {
                    continue;
                }
                let up = end(xs, follow(g, empty, g.first_pred(d), 0), 0);
                let down = end(xs, follow(g, empty, g.first_succ(d), 1), 1);
                xs[d] = choose(xs[d], up, down, least, most);
            }
        }
    }
}

/// Moves an end along its side when that lets its edge run straight;
/// any other end leans toward where its edge goes.
fn settle(
    g: &mut Graph,
    nodes: &[LNode],
    xs: &[f64],
    efk: &[u8],
    etk: &[u8],
    free: &[Vec<i32>; 2],
    empty: Option<&[bool]>,
) {
    let mut ids = Vec::new();
    let mut room = Vec::new();
    let mut all = Vec::new();
    let mut sum: Vec<f64> = Vec::new();
    let mut count: Vec<f64> = Vec::new();
    let mut moved = true;
    let mut pass = 0;
    while moved && pass < 6 {
        moved = false;
        for v in 0..g.real {
            let span = nodes[v].span.min(g.w[v]);
            if span <= 0. || nodes[v].kind != Kind::Node {
                continue;
            }
            for side in 0..2 {
                let kinds = if side == 0 { etk } else { efk };
                side_ends(g, v, side, span, kinds, &mut ids, &mut room);
                if ids.is_empty() {
                    continue;
                }
                if ids.len() == 1 {
                    room.clear();
                    room.push(0.);
                }
                all.clear();
                {
                    let (start, list, other) = if side == 0 {
                        (&g.pred_start, &g.pred_e, &g.ef)
                    } else {
                        (&g.succ_start, &g.succ_e, &g.et)
                    };
                    all.extend(start[v]..start[v + 1]);
                    for a in &mut all {
                        *a = list[*a];
                    }
                    all.sort_by(|&a, &b| g.pos[other[a]].cmp(&g.pos[other[b]]).then(a.cmp(&b)));
                }
                let mut k = 0;
                let mut lo = -span / 2.;
                for i in 0..=all.len() {
                    let held = i < all.len() && kinds[all[i]] == HELD;
                    if i < all.len() && !held {
                        continue;
                    }
                    let mut size = 0;
                    let mut j = i;
                    while j > 0 && kinds[all[j - 1]] != HELD {
                        size += 1;
                        j -= 1;
                    }
                    let dx_held = |g: &Graph, e: usize| {
                        if side == 0 { g.etd[e] } else { g.efd[e] }
                    };
                    let hi = if held {
                        dx_held(g, all[i]) - PORT_PITCH
                    } else {
                        span / 2.
                    };
                    if size > 0 {
                        // an isotonic fit: the places nearest the wanted ones
                        // that keep the order and the room between neighbours.
                        sum.clear();
                        count.clear();
                        let mut before = 0.;
                        for j in 0..size {
                            if j > 0 {
                                before += room[k + j];
                            }
                            let want = wanted(
                                g,
                                nodes,
                                xs,
                                efk,
                                etk,
                                free,
                                empty,
                                (ids[k + j], side, v),
                                span,
                                pass > 0,
                            );
                            sum.push(want - before);
                            count.push(1.);
                            let mut together = j > 0 && room[k + j] == 0.;
                            while sum.len() > 1
                                && (together
                                    || sum[sum.len() - 2] / count[count.len() - 2]
                                        > sum[sum.len() - 1] / count[count.len() - 1])
                            {
                                together = false;
                                let top = sum.pop().unwrap_or_default();
                                let pooled = count.pop().unwrap_or_default();
                                let last = sum.len() - 1;
                                sum[last] += top;
                                count[last] += pooled;
                            }
                        }
                        let total = before;
                        let mut j = 0;
                        before = 0.;
                        for b in 0..sum.len() {
                            let level = if hi - total < lo {
                                (lo + hi - total) / 2.
                            } else {
                                (sum[b] / count[b]).min(hi - total).max(lo)
                            };
                            let dx = if side == 0 { &mut g.etd } else { &mut g.efd };
                            for _ in 0..count[b] as usize {
                                if j > 0 {
                                    before += room[k + j];
                                }
                                if (dx[ids[k + j]] - level - before).abs() > 0.01 {
                                    moved = true;
                                }
                                dx[ids[k + j]] = level + before;
                                j += 1;
                            }
                        }
                        k += size;
                    }
                    if held {
                        lo = dx_held(g, all[i]) + PORT_PITCH;
                    }
                }
            }
        }
        pass += 1;
    }
}

/// Where the end of segment `e` on node `v` should be, from the middle
/// of its side.
#[allow(clippy::too_many_arguments)]
fn wanted(
    g: &Graph,
    nodes: &[LNode],
    xs: &[f64],
    efk: &[u8],
    etk: &[u8],
    free: &[Vec<i32>; 2],
    empty: Option<&[bool]>,
    (e, side, v): (usize, usize, usize),
    span: f64,
    again: bool,
) -> f64 {
    if free[side][v] < 2 {
        return 0.;
    }
    let e = follow(g, empty, e, side);
    let u = if side == 0 { g.ef[e] } else { g.et[e] };
    let point = if side == 0 {
        xs[u] + g.efd[e]
    } else {
        xs[u] + g.etd[e]
    };
    // once the other end has its place, this one comes into line with it
    // if it can.
    if again && (point - xs[v]).abs() <= span / 2. + IN_LINE {
        return (point - xs[v]).clamp(-span / 2., span / 2.);
    }
    let mut middle = point;
    let mut width = 0.;
    let other_kinds = if side == 0 { efk } else { etk };
    if u < g.real && nodes[u].kind == Kind::Node && other_kinds[e] != HELD && free[1 - side][u] >= 2
    {
        width = nodes[u].span.min(g.w[u]).max(0.);
        if width > 0. {
            middle = xs[u];
        }
    }
    let lo = (xs[v] - span / 2.).max(middle - width / 2.);
    let hi = (xs[v] + span / 2.).min(middle + width / 2.);
    if lo > hi + IN_LINE {
        let lean = (span / 2. - LEAN_CLEAR).max(0.);
        return (point - xs[v]).clamp(-lean, lean);
    }
    let place = (xs[v] * width + middle * span) / (width + span);
    place.min(hi).max(lo) - xs[v]
}

/// Half the room a node, bend, or port takes across the flow, with its
/// share of the gap beside it.
pub(super) fn half_room(g: &Graph, opt: &Options, v: usize) -> f64 {
    g.w[v] / 2.
        + if g.kind[v] == Kind::Node {
            opt.node_sep
        } else {
            opt.edge_sep
        } / 2.
}

/// Brings nearly straight edges into line by moving a node a little
/// across the flow, with everything already in line with it.
fn snap(g: &Graph, xs: &mut [f64], empty: Option<&[bool]>, opt: &Options) {
    let passed = |u: usize| empty.is_some_and(|e| g.kind[u] == Kind::Dummy && e[g.rank[u]]);
    let mut a = Vec::new();
    let mut b = Vec::new();
    let mut da = Vec::new();
    let mut db = Vec::new();
    for e in 0..g.ef.len() {
        if passed(g.ef[e]) {
            continue;
        }
        let f = follow(g, empty, e, 1);
        a.push(g.ef[e]);
        b.push(g.et[f]);
        da.push(g.efd[e]);
        db.push(g.etd[f]);
    }
    let off = |xs: &[f64], k: usize| xs[b[k]] + db[k] - xs[a[k]] - da[k];
    let mut block: Vec<usize> = (0..g.n).collect();
    let mut members: Vec<Vec<usize>> = (0..g.n).map(|i| vec![i]).collect();
    let join = |block: &mut Vec<usize>, members: &mut Vec<Vec<usize>>, x: usize, y: usize| {
        let mut keep = block[x];
        let mut drop = block[y];
        if keep == drop {
            return;
        }
        if members[keep].len() < members[drop].len() {
            std::mem::swap(&mut keep, &mut drop);
        }
        let moved = std::mem::take(&mut members[drop]);
        for &v in &moved {
            block[v] = keep;
        }
        members[keep].extend(moved);
    };
    let mut near = Vec::new();
    for k in 0..a.len() {
        let d = off(xs, k).abs();
        if d < 0.01 {
            join(&mut block, &mut members, a[k], b[k]);
        } else if d <= SNAP {
            near.push(k);
        }
    }
    if near.is_empty() {
        return;
    }
    near.sort_by(|&x, &y| {
        off(xs, x)
            .abs()
            .total_cmp(&off(xs, y).abs())
            .then(x.cmp(&y))
    });
    let gap = |v: usize| half_room(g, opt, v);
    let free = |xs: &[f64], block: &[usize], members: &[Vec<usize>], id: usize, shift: f64| {
        for &v in &members[id] {
            let s = g.layer_start[g.rank[v]];
            let end = g.layer_start[g.rank[v] + 1];
            let i = s + g.pos[v];
            if i > s {
                let left = g.order[i - 1];
                if block[left] != id && xs[v] + shift - xs[left] < gap(v) + gap(left) - 0.01 {
                    return false;
                }
            }
            if i + 1 < end {
                let right = g.order[i + 1];
                if block[right] != id && xs[right] - xs[v] - shift < gap(v) + gap(right) - 0.01 {
                    return false;
                }
            }
        }
        true
    };
    for k in near {
        let d = off(xs, k);
        if d.abs() < 0.01 {
            join(&mut block, &mut members, a[k], b[k]);
            continue;
        }
        if d.abs() > SNAP || block[a[k]] == block[b[k]] {
            continue;
        }
        let upper = block[a[k]];
        let lower = block[b[k]];
        let first = if members[upper].len() <= members[lower].len() {
            upper
        } else {
            lower
        };
        let second = if first == upper { lower } else { upper };
        for id in [first, second] {
            let shift = if id == upper { d } else { -d };
            if !free(xs, &block, &members, id, shift) {
                continue;
            }
            for &v in &members[id] {
                xs[v] += shift;
            }
            join(&mut block, &mut members, a[k], b[k]);
            break;
        }
    }
}

/// Marks the ranks that hold nothing but bends, if there are any.
fn empty_ranks(g: &Graph) -> Option<Vec<bool>> {
    let mut empty = vec![false; g.max_rank + 1];
    let mut any = false;
    for r in 1..g.max_rank {
        let range = g.layer_start[r]..g.layer_start[r + 1];
        let only =
            !range.is_empty() && range.into_iter().all(|i| g.kind[g.order[i]] == Kind::Dummy);
        if only {
            empty[r] = true;
            any = true;
        }
    }
    any.then_some(empty)
}

/// Moves the bends in ranks of bends only onto the straight line between
/// the nearest held points of their edges, and marks those that can leave
/// the route. `sep` is the room kept between twins' bends.
fn straighten(
    g: &Graph,
    xs: &mut [f64],
    empty: &[bool],
    first_dummy: &[usize],
    span: &[usize],
    sep: f64,
    on_line: &mut [bool],
) {
    let n = xs.len();
    let mut want = vec![0.; n];
    let mut from = vec![0.; n];
    let mut to = vec![0.; n];
    for ei in 0..first_dummy.len() {
        let d0 = first_dummy[ei];
        if d0 == NONE {
            continue;
        }
        let end = d0 + span[ei] - 1;
        let base = g.rank[d0];
        let mut d = d0;
        while d < end {
            if !empty[base + d - d0] {
                d += 1;
                continue;
            }
            let mut last = d;
            while last + 1 < end && empty[base + last + 1 - d0] {
                last += 1;
            }
            let above = g.first_pred(d);
            let below = g.first_succ(last);
            let x0 = xs[g.ef[above]] + g.efd[above];
            let x1 = xs[g.et[below]] + g.etd[below];
            let steps = (last - d + 2) as f64;
            for k in d..=last {
                want[k] = x0 + (x1 - x0) * (k - d + 1) as f64 / steps;
                from[k] = x0;
                to[k] = x1;
            }
            d = last + 1;
        }
    }
    let mut twins = Vec::new();
    for r in 1..g.max_rank {
        if !empty[r] {
            continue;
        }
        let mut row: Vec<usize> = g.order[g.layer_start[r]..g.layer_start[r + 1]].to_vec();
        row.sort_by(|&a, &b| {
            from[a]
                .total_cmp(&from[b])
                .then(to[a].total_cmp(&to[b]))
                .then(a.cmp(&b))
        });
        let mut i = 0;
        while i < row.len() {
            twins.clear();
            let mut j = i;
            while j < row.len()
                && (from[row[j]] - from[row[i]]).abs() < 1.
                && (to[row[j]] - to[row[i]]).abs() < 1.
            {
                twins.push(row[j]);
                j += 1;
            }
            twins.sort_by_key(|&d| g.pos[d]);
            let count = twins.len();
            for (k, &d) in twins.iter().enumerate() {
                xs[d] = want[d] + (k as f64 - (count as f64 - 1.) / 2.) * sep;
                if count == 1 || sep == 0. {
                    on_line[d] = true;
                }
            }
            i = j;
        }
    }
}

/// In a rank of labels and bends, a bend whose edge would pass clear of
/// every label anyway leaves the route.
fn past_labels(
    g: &Graph,
    xs: &mut [f64],
    first_dummy: &[usize],
    span: &[usize],
    clear: f64,
    on_line: &mut [bool],
) {
    let mut labelled = vec![false; g.max_rank + 1];
    let mut any = false;
    for r in 1..g.max_rank {
        let mut labels = false;
        let mut others = false;
        for i in g.layer_start[r]..g.layer_start[r + 1] {
            match g.kind[g.order[i]] {
                Kind::Label => labels = true,
                Kind::Dummy => {}
                _ => others = true,
            }
        }
        if labels && !others {
            labelled[r] = true;
            any = true;
        }
    }
    if !any {
        return;
    }
    for ei in 0..first_dummy.len() {
        let d0 = first_dummy[ei];
        if d0 == NONE {
            continue;
        }
        let end = d0 + span[ei] - 1;
        for d in d0..end {
            if g.kind[d] != Kind::Dummy || !labelled[g.rank[d]] {
                continue;
            }
            let mut first = d;
            let mut last = d;
            while first > d0 && on_line[first - 1] {
                first -= 1;
            }
            while last + 1 < end && on_line[last + 1] {
                last += 1;
            }
            let above = g.first_pred(first);
            let below = g.first_succ(last);
            let from = xs[g.ef[above]] + g.efd[above];
            let to = xs[g.et[below]] + g.etd[below];
            let lo = from.min(to) - clear;
            let hi = from.max(to) + clear;
            let r = g.rank[d];
            let blocked = (g.layer_start[r]..g.layer_start[r + 1]).any(|i| {
                let label = g.order[i];
                g.kind[label] == Kind::Label
                    && xs[label] + g.w[label] / 2. > lo
                    && xs[label] - g.w[label] / 2. < hi
            });
            if blocked {
                continue;
            }
            on_line[d] = true;
            let steps = (last - first + 2) as f64;
            for k in first..=last {
                xs[k] = from + (to - from) * (k - first + 1) as f64 / steps;
            }
        }
    }
}
