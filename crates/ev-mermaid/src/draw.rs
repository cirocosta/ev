//! What the diagrams drawn with the compound layout share: boxes and
//! hairlines, labels as text, the patch behind an edge label, and groups
//! with their titles.
//!
//! The group title placement follows Pele's `src/svg/cluster.ts` (MIT,
//! see NOTICE).

use std::collections::HashMap;

use crate::f32_of;
use crate::label::Label;
use crate::layout::compound::{CEdge, CNode};
use crate::scene::{Anchor, Font, Item, Paint, Role, Stroke, pt};
use crate::shapes::RADIUS;

/// The padding inside a group around its members.
pub const GROUP_PAD: f64 = 20.;

/// The outline of nodes, groups, and notes.
pub const HAIRLINE: Option<Stroke> = Some(Stroke {
    role: Role::Border,
    width: 1.,
    dash: None,
});

pub fn rect(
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

/// One line of text, `(x, y)` its start or middle and the middle of its
/// line box.
pub fn text(x: f64, y: f64, text: String, font: Font, role: Role, anchor: Anchor) -> Item {
    let p = pt(x, y);
    Item::Text {
        x: p.x,
        y: p.y,
        text,
        font,
        role,
        anchor,
    }
}

/// A label's lines as text items centered at `(x, y)`.
pub fn text_items(label: &Label, x: f64, y: f64, role: Role) -> Vec<Item> {
    let Some(font) = label.font else {
        return Vec::new();
    };
    label
        .line_centers(y)
        .map(|(cy, line)| text(x, cy, line.to_string(), font, role, Anchor::Middle))
        .collect()
}

/// An edge label centered at `(x, y)` on a patch of the background, so
/// that the line stops short of its text.
pub fn edge_label(label: &Label, x: f64, y: f64) -> Vec<Item> {
    let w = label.width + 8.;
    let mut items = vec![rect(
        x - w / 2.,
        y - label.height / 2.,
        w,
        label.height,
        3.,
        Some(Paint::solid(Role::Canvas)),
        None,
    )];
    items.extend(text_items(label, x, y, Role::Text));
    items
}

/// Room for a label along one axis: its size and padding, or none
/// without one.
pub fn room(size: f64, pad: f64) -> f64 {
    if size > 0. { size + pad } else { 0. }
}

/// The room an edge's label takes in the layout: its width and height.
pub fn label_room(label: &Label) -> (f64, f64) {
    (room(label.width, 12.), room(label.height, 4.))
}

/// A group's layout node, padded around its members and its title.
pub fn titled_group(title: &Label) -> CNode {
    let pad_top = if title.height > 0. {
        title.height + 16.
    } else {
        GROUP_PAD
    };
    let mut c = CNode::group(GROUP_PAD, pad_top, GROUP_PAD);
    c.min_w = title.width + 2. * GROUP_PAD - 12.;
    c
}

/// The box of a group, with its top left corner at `(x, y)`.
pub fn group_frame(x: f64, y: f64, w: f64, h: f64, radius: f64) -> Item {
    let fill = Some(Paint {
        role: Role::SurfaceAlt,
        alpha: 0.5,
    });
    rect(x, y, w, h, radius, fill, HAIRLINE)
}

/// A group's box, laid out at `c`, and its title, which goes over the
/// edges that enter the group through it.
pub fn group(c: &CNode, title: &Label, crossings: &HashMap<i64, Vec<f64>>) -> (Item, Vec<Item>) {
    let frame = group_frame(c.x - c.w / 2., c.y - c.h / 2., c.w, c.h, RADIUS);
    let x = title_x(c, title.width, crossings);
    let y = c.y - c.h / 2. + 8. + title.height / 2.;
    (frame, text_items(title, x, y, Role::Muted))
}

/// The x of every route point, by its rounded y: where edges cross the
/// top borders of groups.
pub fn crossings(cedges: &[CEdge]) -> HashMap<i64, Vec<f64>> {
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
pub fn title_x(c: &CNode, width: f64, crossings: &HashMap<i64, Vec<f64>>) -> f64 {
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
