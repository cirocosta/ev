//! Layout: three passes over the node array.
//!
//! 1. **Widths.** Bottom-up, every node gets an *intrinsic* width (what
//!    its content asks for, clamped by its own limits) and a *minimum*
//!    width (how far it can shrink). Top-down, each parent hands widths to
//!    its children.
//! 2. **Wrapping.** Each text is broken at its resolved width, which gives
//!    its height.
//! 3. **Heights and positions.** The same two sweeps on the vertical axis,
//!    then positions with alignment, gaps and padding, rounded to device
//!    pixels so text never lands on a fractional pixel.
//!
//! Sizing rules, per child, along a parent's content box:
//!
//! - `Fixed(v)`: `v`.
//! - `Fit { min, max }`: the sum (main axis) or maximum (cross axis) of the
//!   children's contributions, plus padding and gaps, clamped to
//!   `min..=max`. A `Fixed` child contributes its size, a `Fit` child its
//!   intrinsic size, a `Grow` child its `min`, a `Percent` child nothing.
//! - `Percent(p)`: `p` percent of the parent's content box.
//! - `Grow { weight, min, max }`: on the main axis, a share of what the
//!   other children leave, by weight. A share outside `min..=max` is
//!   clamped and frozen, and the space it frees or takes is shared again
//!   until none changes. On the cross axis it fills the content box,
//!   clamped.
//!
//! Shrinking: when the fixed, fit and percent children and the minimums of
//! the grow children together exceed the content box, `Fit` children give
//! up size toward their minimum, in proportion to how much each can give.
//! A minimum is the node's own `min`, or for text the longest unbreakable
//! segment when it wraps (the whole text when it does not), or the sum
//! (main) or maximum (cross) of the children's minimums. A node that
//! clips or scrolls has minimum zero. Heights never shrink: a text's
//! height follows from its wrapped width.
//!
//! Overflow: a child that still does not fit overflows its parent, from
//! the start edge whatever the alignment, and is clipped when a clipping
//! ancestor says so. Sizes are never negative and never NaN: styles are
//! sanitized when declared and every clamp tolerates inverted bounds.
//!
//! Scrolling: along its main axis a scroll container lays its children out
//! unbounded (a `Grow` child takes its intrinsic size, a `Percent` child
//! its share of the viewport) and shifts them by the retained offset,
//! clamped to the content and rounded to device pixels.
//!
//! Floating layers are separate trees: sized against the window, then
//! placed by their anchor after the main tree. A float is clamped to
//! keep its top-left corner inside the window, then to keep its far
//! edges inside when it fits.

// `i` (node), `a` (axis), `m` and `c` (main and cross axes) are the notation
// of every pass; longer names would hide the symmetry between them.
#![allow(clippy::many_single_char_names)]

use ev_draw::geom::{Point, Rect, Size};

use crate::id::Id;
use crate::node::{Float, NONE, Node, Table, Unit, flag};
use crate::style::{Align, Anchor, Side, Sizing};
use crate::text_cache::TextCache;

/// Differences below this are noise, not violations.
const EPS: f32 = 1e-4;

/// `v` limited to `lo..=hi`; inverted bounds give `hi`, NaN gives `lo`.
fn clamp(v: f32, lo: f32, hi: f32) -> f32 {
    v.max(lo).min(hi)
}

/// Rounds a position to a device pixel.
fn px(v: f32, scale: f32) -> f32 {
    (v * scale).round() / scale
}

/// Walks the non-floating children of a node without borrowing the array
/// between steps, so the caller can write to the children it visits.
struct Kids {
    next: usize,
    end: usize,
}

impl Kids {
    fn of(nodes: &[Node], parent: usize) -> Kids {
        Kids {
            next: parent + 1,
            end: nodes[parent].end as usize,
        }
    }

    fn advance(&mut self, nodes: &[Node]) -> Option<usize> {
        while self.next < self.end {
            let c = self.next;
            self.next = nodes[c].end as usize;
            if !nodes[c].has(flag::FLOAT) {
                return Some(c);
            }
        }
        None
    }
}

/// What a child adds to a fit parent along axis `a`: its size and its
/// minimum.
fn contribution(c: &Node, a: usize) -> (f32, f32) {
    match c.style.sizing(a) {
        Sizing::Fixed(v) => (v, v),
        Sizing::Fit { .. } => (c.intrinsic[a], c.min[a]),
        Sizing::Grow { min, .. } => (min, min),
        Sizing::Percent(_) => (0.0, 0.0),
    }
}

/// Bottom-up: intrinsic and minimum size along axis `a` for every node.
fn fit(nodes: &mut [Node], a: usize) {
    for i in (0..nodes.len()).rev() {
        let (mut ci, mut cm) = content(nodes, i, a);
        let n = &mut nodes[i];
        if n.has(flag::CLIP | flag::SCROLL) {
            cm = 0.0;
        }
        let (ps, pe) = n.style.padding.axis(a);
        ci += ps + pe;
        cm += ps + pe;
        let (intrinsic, min) = match n.style.sizing(a) {
            Sizing::Fixed(v) => (v, v),
            Sizing::Fit { min, max } => (clamp(ci, min, max), clamp(cm, min, max)),
            Sizing::Grow { min, max, .. } => (clamp(ci, min, max), min),
            Sizing::Percent(_) => (0.0, 0.0),
        };
        n.intrinsic[a] = intrinsic;
        n.min[a] = min;
    }
}

/// What the content of node `i` asks for along axis `a`, without padding.
fn content(nodes: &[Node], i: usize, a: usize) -> (f32, f32) {
    let n = &nodes[i];
    if n.text != NONE {
        return if a == 0 {
            (n.text_w, n.text_min)
        } else {
            (n.text_h, n.text_h)
        };
    }
    let main = n.style.direction.axis() == a;
    let (mut sum, mut sum_min, mut most, mut most_min, mut count) =
        (0.0f32, 0.0f32, 0.0f32, 0.0f32, 0u32);
    let mut kids = Kids::of(nodes, i);
    while let Some(c) = kids.advance(nodes) {
        let (extent, shrunk) = contribution(&nodes[c], a);
        sum += extent;
        sum_min += shrunk;
        most = most.max(extent);
        most_min = most_min.max(shrunk);
        count += 1;
    }
    if main {
        #[allow(clippy::cast_precision_loss)] // child counts are small
        let gaps = n.style.gap * count.saturating_sub(1) as f32;
        (sum + gaps, sum_min + gaps)
    } else {
        (most, most_min)
    }
}

/// Top-down: the size of a tree's root against the window.
fn root_size(n: &Node, a: usize, window: f32) -> f32 {
    match n.style.sizing(a) {
        Sizing::Fixed(v) => v,
        Sizing::Fit { .. } => n.intrinsic[a],
        Sizing::Grow { min, max, .. } => clamp(window, min, max),
        Sizing::Percent(p) => p / 100.0 * window,
    }
}

/// Top-down: sizes along axis `a` for every node.
fn size(nodes: &mut [Node], a: usize, window: [f32; 2]) {
    for i in 0..nodes.len() {
        if nodes[i].parent == NONE || nodes[i].has(flag::FLOAT) {
            nodes[i].size[a] = root_size(&nodes[i], a, window[a]);
        }
        if nodes[i].text == NONE && nodes[i].end as usize > i + 1 {
            place(nodes, i, a);
        }
    }
}

/// Sizes the children of `i` along axis `a`.
fn place(nodes: &mut [Node], i: usize, a: usize) {
    let n = &nodes[i];
    let main = n.style.direction.axis() == a;
    let (ps, pe) = n.style.padding.axis(a);
    let avail = (n.size[a] - ps - pe).max(0.0);
    let (gap, scrolls) = (n.style.gap, n.has(flag::SCROLL));
    let mut kids = Kids::of(nodes, i);
    if !main {
        while let Some(c) = kids.advance(nodes) {
            let c = &mut nodes[c];
            c.size[a] = match c.style.sizing(a) {
                Sizing::Fixed(v) => v,
                Sizing::Fit { .. } => c.intrinsic[a].min(avail.max(c.min[a])),
                Sizing::Grow { min, max, .. } => clamp(avail, min, max),
                Sizing::Percent(p) => p / 100.0 * avail,
            };
        }
        return;
    }

    let (mut used, mut grow_min, mut weight, mut count, mut grows) =
        (0.0f32, 0.0f32, 0.0f32, 0u32, 0u32);
    while let Some(c) = kids.advance(nodes) {
        count += 1;
        let c = &mut nodes[c];
        c.frozen = false;
        let v = match c.style.sizing(a) {
            Sizing::Fixed(v) => v,
            Sizing::Fit { .. } => c.intrinsic[a],
            Sizing::Percent(p) => p / 100.0 * avail,
            Sizing::Grow { weight: w, min, .. } => {
                grow_min += min;
                weight += w;
                grows += 1;
                // provisional; the grow loop settles it
                min
            }
        };
        c.size[a] = v;
        if !matches!(c.style.sizing(a), Sizing::Grow { .. }) {
            used += v;
        }
    }
    #[allow(clippy::cast_precision_loss)] // child counts are small
    let gaps = gap * count.saturating_sub(1) as f32;
    if scrolls {
        // unbounded: nothing is left to share, grow children take their content
        let mut kids = Kids::of(nodes, i);
        while let Some(c) = kids.advance(nodes) {
            let c = &mut nodes[c];
            if let Sizing::Grow { min, max, .. } = c.style.sizing(a) {
                c.size[a] = clamp(c.intrinsic[a], min, max);
            }
        }
        return;
    }
    let excess = used + gaps + grow_min - avail;
    if excess > EPS {
        used -= shrink(nodes, i, a, excess);
    }
    if grows > 0 {
        grow(nodes, i, a, (avail - used - gaps).max(0.0), weight);
    }
}

/// Takes `excess` out of the `Fit` children of `i`, each in proportion to
/// how far it is above its minimum. Returns how much it took.
fn shrink(nodes: &mut [Node], i: usize, a: usize, excess: f32) -> f32 {
    let room = |c: &Node| {
        if matches!(c.style.sizing(a), Sizing::Fit { .. }) {
            (c.size[a] - c.min[a]).max(0.0)
        } else {
            0.0
        }
    };
    let mut total = 0.0;
    let mut kids = Kids::of(nodes, i);
    while let Some(c) = kids.advance(nodes) {
        total += room(&nodes[c]);
    }
    if total <= 0.0 {
        return 0.0;
    }
    let share = (excess / total).min(1.0);
    let mut kids = Kids::of(nodes, i);
    while let Some(c) = kids.advance(nodes) {
        let r = room(&nodes[c]);
        nodes[c].size[a] -= r * share;
    }
    total * share
}

/// Shares `space` among the grow children of `i` by weight. A share
/// outside a child's limits freezes the child at the limit; the space it
/// frees or takes goes back to the rest, until no share violates.
fn grow(nodes: &mut [Node], i: usize, a: usize, mut space: f32, mut weight: f32) {
    loop {
        let (mut taken, mut gone, mut froze) = (0.0f32, 0.0f32, false);
        let mut kids = Kids::of(nodes, i);
        while let Some(c) = kids.advance(nodes) {
            let c = &mut nodes[c];
            let Sizing::Grow {
                weight: w,
                min,
                max,
            } = c.style.sizing(a)
            else {
                continue;
            };
            if c.frozen {
                continue;
            }
            let share = if weight > 0.0 {
                space * w / weight
            } else {
                0.0
            };
            let v = clamp(share, min, max);
            c.size[a] = v;
            if (v - share).abs() > EPS {
                c.frozen = true;
                taken += v;
                gone += w;
                froze = true;
            }
        }
        if !froze {
            return;
        }
        space = (space - taken).max(0.0);
        weight -= gone;
    }
}

/// Breaks every text at its resolved width and records its height.
fn wrap(nodes: &mut [Node], texts: &mut TextCache) {
    for n in nodes.iter_mut().filter(|n| n.text != NONE) {
        n.text_h = texts.wrap_to(n.text, n.size[0]);
    }
}

/// Where along an edge of `extent` a box of `size` sits.
fn align(align: Align, free: f32) -> f32 {
    match align {
        Align::Start => 0.0,
        Align::Center => free.max(0.0) / 2.0,
        Align::End => free.max(0.0),
    }
}

/// Positions the children of `i` (absolute, device-pixel rounded), their
/// clips, and the scroll offset of `i` if it scrolls.
fn position_children(nodes: &mut [Node], i: usize, scale: f32) {
    let n = &nodes[i];
    let m = n.style.direction.axis();
    let c = 1 - m;
    let (pms, pme) = n.style.padding.axis(m);
    let (pcs, pce) = n.style.padding.axis(c);
    let avail_m = (n.size[m] - pms - pme).max(0.0);
    let avail_c = (n.size[c] - pcs - pce).max(0.0);
    let (gap, scrolls, at, clip) = (n.style.gap, n.has(flag::SCROLL), n.pos, n.clip);
    let (align_m, align_c, requested) = (n.style.align_main, n.style.align_cross, n.scroll);

    let (mut total, mut count) = (0.0f32, 0u32);
    let mut kids = Kids::of(nodes, i);
    while let Some(k) = kids.advance(nodes) {
        total += nodes[k].size[m];
        count += 1;
    }
    #[allow(clippy::cast_precision_loss)] // child counts are small
    {
        total += gap * count.saturating_sub(1) as f32;
    }
    let start = if scrolls {
        let offset = px(clamp(requested, 0.0, (total - avail_m).max(0.0)), scale);
        nodes[i].scroll = offset;
        nodes[i].content = total + pms + pme;
        pms - offset
    } else {
        pms + align(align_m, avail_m - total)
    };

    let mut cursor = start;
    let mut kids = Kids::of(nodes, i);
    while let Some(k) = kids.advance(nodes) {
        let k = &mut nodes[k];
        k.pos[m] = px(at[m] + cursor, scale);
        k.pos[c] = px(at[c] + pcs + align(align_c, avail_c - k.size[c]), scale);
        k.clip = if k.has(flag::CLIP) {
            clip.intersect(k.rect())
        } else {
            clip
        };
        cursor += k.size[m] + gap;
    }
}

/// Positions the tree under `root`, leaving other floats' trees alone.
fn position_tree(nodes: &mut [Node], root: usize, scale: f32) {
    let end = nodes[root].end as usize;
    let mut i = root;
    while i < end {
        if i != root && nodes[i].has(flag::FLOAT) {
            i = nodes[i].end as usize;
            continue;
        }
        position_children(nodes, i, scale);
        i += 1;
    }
}

/// Where a float of `size` goes for its anchor.
fn anchor_position(
    anchor: &Anchor,
    size: Size,
    window: Size,
    node: impl Fn(Id) -> Option<Rect>,
) -> Point {
    let along = |a: Align, start: f32, extent: f32, own: f32| start + align(a, extent - own);
    match *anchor {
        Anchor::Window { x, y, offset } => Point::new(
            along(x, 0.0, window.w, size.w) + offset.x,
            along(y, 0.0, window.h, size.h) + offset.y,
        ),
        Anchor::Point(p) => p,
        Anchor::Node {
            id,
            side,
            align: a,
            offset,
        } => {
            let Some(r) = node(id) else {
                return Point::new(0.0, 0.0);
            };
            let (x, y) = match side {
                Side::Below => (along(a, r.x, r.w, size.w), r.y + r.h),
                Side::Above => (along(a, r.x, r.w, size.w), r.y - size.h),
                Side::Right => (r.x + r.w, along(a, r.y, r.h, size.h)),
                Side::Left => (r.x - size.w, along(a, r.y, r.h, size.h)),
            };
            Point::new(x + offset.x, y + offset.y)
        }
    }
}

/// The window and scale a layout runs for.
#[derive(Copy, Clone)]
pub(crate) struct Env {
    pub window: Size,
    pub scale: f32,
}

/// Runs the three passes and positions every tree. `prev` is the frame on
/// screen, consulted for anchors whose node this frame has not placed yet.
pub(crate) fn run(
    table: &mut Table,
    floats: &[Float],
    texts: &mut TextCache,
    env: Env,
    prev: &Table,
) {
    let window = [env.window.w, env.window.h];
    {
        let nodes = &mut table.nodes[..];
        fit(nodes, 0);
        size(nodes, 0, window);
        wrap(nodes, texts);
        fit(nodes, 1);
        size(nodes, 1, window);
    }
    let full = Rect::new(0.0, 0.0, env.window.w, env.window.h);
    table.nodes[0].pos = [0.0, 0.0];
    table.nodes[0].clip = full;
    position_tree(&mut table.nodes, 0, env.scale);
    for (k, f) in floats.iter().enumerate() {
        let at = f.node as usize;
        let own = Size::new(table.nodes[at].size[0], table.nodes[at].size[1]);
        // a node in a later float has no position yet
        let placed = |j: usize| {
            !floats[k + 1..]
                .iter()
                .any(|g| (g.node as usize..table.nodes[g.node as usize].end as usize).contains(&j))
        };
        let lookup = |id: Id| {
            let found = table.find(id, 0).filter(|&j| placed(j));
            match found {
                Some(j) => Some(table.nodes[j].rect()),
                None => prev.rect_of(id),
            }
        };
        let p = anchor_position(&f.anchor, own, env.window, lookup);
        // keep the far edges in the window when the float fits, then the
        // near edges in regardless
        let x = p.x.min(env.window.w - own.w).max(0.0);
        let y = p.y.min(env.window.h - own.h).max(0.0);
        let n = &mut table.nodes[at];
        n.pos = [px(x, env.scale), px(y, env.scale)];
        n.clip = full;
        position_tree(&mut table.nodes, at, env.scale);
    }
}

/// Fills in each unit's origin and clip from the laid out nodes: a
/// scroll container's chunk origin moves with its offset, so scrolling
/// changes a slot and rebuilds nothing.
pub(crate) fn place_units(nodes: &[Node], units: &mut [Unit]) {
    for u in units {
        let n = &nodes[u.root as usize];
        let mut origin = [n.pos[0], n.pos[1]];
        if n.has(flag::SCROLL) {
            origin[n.style.direction.axis()] -= n.scroll;
        }
        u.origin = Point::new(origin[0], origin[1]);
        u.clip = n.clip;
    }
}
