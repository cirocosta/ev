//! The flat node array and the tables around it.
//!
//! A frame declares nodes in pre-order into a [`Table`]: a node's subtree
//! is the range `index..end`, so children are found by hopping from
//! `index + 1` to each child's `end`, and no pointers or boxes exist. The
//! table of the frame on screen stays alive until the next frame commits;
//! it is the geometry table that input is resolved against, and it is
//! swapped, not copied, at commit.
//!
//! Limits: at most `u32::MAX - 1` nodes per frame. Lookups by id are a
//! hint check plus a linear scan of a parallel id array, which is cheap
//! for hundreds of nodes and meant for chrome, not for lists of thousands
//! (those are surfaces).

use std::cell::Cell;

use ev_draw::geom::{Point, Rect};

use crate::id::Id;
use crate::style::{Anchor, Role, Style};

/// No node, no unit, no text.
pub(crate) const NONE: u32 = u32::MAX;

/// Bits of `Node::flags`.
pub(crate) mod flag {
    /// A pointer target: it gets hover, press and click.
    pub const HIT: u16 = 1;
    /// A scroll container: it consumes the wheel.
    pub const SCROLL: u16 = 1 << 1;
    /// Reached by Tab.
    pub const FOCUS: u16 = 1 << 2;
    /// Clips its children.
    pub const CLIP: u16 = 1 << 3;
    /// The root of a floating layer.
    pub const FLOAT: u16 = 1 << 4;
    /// Inside a floating layer (or its root).
    pub const IN_FLOAT: u16 = 1 << 5;
    /// Wants the wheel itself (a reserved surface).
    pub const WHEEL: u16 = 1 << 6;
    /// Gets hover and press overlays.
    pub const HIGHLIGHT: u16 = 1 << 7;
}

/// One declared node with its layout results. Axis arrays are indexed 0
/// for x and 1 for y.
pub(crate) struct Node {
    pub id: Id,
    pub role: Role,
    pub flags: u16,
    pub style: Style,
    /// The declaring parent, `NONE` for the root.
    pub parent: u32,
    /// One past the last node of the subtree.
    pub end: u32,
    /// The paint unit this node belongs to.
    pub unit: u32,
    /// The text cache slot of a label, else `NONE`.
    pub text: u32,
    /// The label's bytes in the table's string buffer.
    pub label: (u32, u32),
    /// A label's natural width, its longest unbreakable segment, and its
    /// height after wrapping.
    pub text_w: f32,
    pub text_min: f32,
    pub text_h: f32,
    /// The scroll offset asked for, then the one that was applied (clamped
    /// and rounded to device pixels).
    pub scroll: f32,
    /// The content extent along the main axis of a scroll container.
    pub content: f32,
    /// Size from the content, clamped by the node's own limits.
    pub intrinsic: [f32; 2],
    /// Smallest size the node can shrink to.
    pub min: [f32; 2],
    pub size: [f32; 2],
    /// Window position of the top-left corner.
    pub pos: [f32; 2],
    /// The window region this node can show in: ancestors' clips, and its
    /// own rectangle when it clips.
    pub clip: Rect,
    /// Scratch for the grow pass.
    pub frozen: bool,
}

impl Node {
    pub fn rect(&self) -> Rect {
        Rect::new(self.pos[0], self.pos[1], self.size[0], self.size[1])
    }

    pub fn has(&self, bits: u16) -> bool {
        self.flags & bits != 0
    }
}

/// The nodes of one frame, their ids side by side for scanning, and the
/// labels' text.
pub(crate) struct Table {
    pub nodes: Vec<Node>,
    ids: Vec<u64>,
    pub strings: String,
    /// How far the last successful lookup was from its hint; the next one
    /// tries there first, so an insertion early in the tree costs one scan.
    drift: Cell<isize>,
}

impl Table {
    pub fn new() -> Self {
        Self {
            nodes: Vec::new(),
            ids: Vec::new(),
            strings: String::new(),
            drift: Cell::new(0),
        }
    }

    pub fn clear(&mut self) {
        self.nodes.clear();
        self.ids.clear();
        self.strings.clear();
        self.drift.set(0);
    }

    pub fn push(&mut self, node: Node) -> usize {
        self.ids.push(node.id.raw());
        self.nodes.push(node);
        self.nodes.len() - 1
    }

    /// The index of `id`. `expected` is where the node would be if the
    /// tree did not change since this table was built.
    pub fn find(&self, id: Id, expected: usize) -> Option<usize> {
        let raw = id.raw();
        let hit = |at: Option<usize>| at.filter(|&i| self.ids.get(i) == Some(&raw));
        let drifted = expected.checked_add_signed(self.drift.get());
        if let Some(i) = hit(drifted).or_else(|| hit(Some(expected))) {
            return Some(i);
        }
        let found = self.ids.iter().position(|&x| x == raw)?;
        let delta = isize::try_from(found).unwrap_or(0) - isize::try_from(expected).unwrap_or(0);
        self.drift.set(delta);
        Some(found)
    }

    pub fn rect_of(&self, id: Id) -> Option<Rect> {
        self.find(id, 0).map(|i| self.nodes[i].rect())
    }

    pub fn label(&self, node: &Node) -> &str {
        let (start, end) = (node.label.0 as usize, node.label.1 as usize);
        self.strings.get(start..end).unwrap_or("")
    }

    /// The topmost node under `p` that takes pointer input or blocks it:
    /// floating layers above the tree, later nodes above earlier ones,
    /// children above parents. A node only counts where it is visible.
    pub fn hit(&self, p: Point) -> Option<usize> {
        for in_float in [true, false] {
            for (i, n) in self.nodes.iter().enumerate().rev() {
                if n.has(flag::IN_FLOAT) != in_float || !n.has(flag::HIT | flag::FLOAT) {
                    continue;
                }
                if n.clip.contains(p) && n.rect().contains(p) {
                    return Some(i);
                }
            }
        }
        None
    }

    /// The first node under `p` that consumes the wheel, searching from
    /// the top: a scroll container, a reserved surface that wants the
    /// wheel, or a floating layer's root, which blocks what lies below.
    pub fn wheel_target(&self, p: Point) -> Option<usize> {
        for in_float in [true, false] {
            for (i, n) in self.nodes.iter().enumerate().rev() {
                if n.has(flag::IN_FLOAT) != in_float
                    || !n.has(flag::SCROLL | flag::WHEEL | flag::FLOAT)
                {
                    continue;
                }
                if n.clip.contains(p) && n.rect().contains(p) {
                    return Some(i);
                }
            }
        }
        None
    }

    /// The next focusable node after `from` in declaration order, wrapping
    /// around; `None` when no node is focusable.
    pub fn focus_step(&self, from: Option<Id>, forward: bool) -> Option<Id> {
        let n = self.nodes.len();
        let at = from.and_then(|id| self.find(id, 0));
        for step in 1..=n {
            let i = match (forward, at) {
                (true, Some(a)) => (a + step) % n,
                (true, None) => step - 1,
                (false, Some(a)) => (a + n - step % n) % n,
                (false, None) => n - step,
            };
            if self.nodes[i].has(flag::FOCUS) {
                return Some(self.nodes[i].id);
            }
        }
        None
    }
}

/// How a paint unit relates to its parent.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum UnitKind {
    /// The window's own layer.
    Root,
    /// A subtree marked `Style::layer`.
    Layer,
    /// A floating layer.
    Float,
    /// A clipping subtree: its own decoration is painted by the parent
    /// unit, its children into a chunk that a slot clips and offsets.
    Clip,
}

/// A subtree painted into one retained chunk.
pub(crate) struct Unit {
    pub root: u32,
    pub id: Id,
    pub kind: UnitKind,
    pub in_float: bool,
    /// Where chunk-local (0, 0) sits in the window.
    pub origin: Point,
    pub clip: Rect,
}

/// A floating layer's root and where it asked to be.
pub(crate) struct Float {
    pub node: u32,
    pub anchor: Anchor,
}

#[cfg(test)]
mod tests {
    use ev_draw::geom::Rect;

    use super::*;

    fn node(id: Id, flags: u16) -> Node {
        Node {
            id,
            role: Role::None,
            flags,
            style: Style::default(),
            parent: NONE,
            end: 0,
            unit: 0,
            text: NONE,
            label: (0, 0),
            text_w: 0.0,
            text_min: 0.0,
            text_h: 0.0,
            scroll: 0.0,
            content: 0.0,
            intrinsic: [0.0; 2],
            min: [0.0; 2],
            size: [10.0, 10.0],
            pos: [0.0, 0.0],
            clip: Rect::new(0.0, 0.0, 100.0, 100.0),
            frozen: false,
        }
    }

    fn table(ids: &[(&str, u16)]) -> Table {
        let mut t = Table::new();
        for &(key, flags) in ids {
            let i = t.push(node(Id::new(key), flags));
            t.nodes[i].end = u32::try_from(i + 1).unwrap_or(0);
        }
        t
    }

    #[test]
    fn find_survives_an_insertion_by_learning_the_drift() {
        let old = table(&[("a", 0), ("b", 0), ("c", 0), ("d", 0)]);
        // "x" was inserted at the front of the new frame: every hint is one off
        assert_eq!(old.find(Id::new("b"), 1), Some(1));
        assert_eq!(old.find(Id::new("c"), 3), Some(2));
        assert_eq!(old.find(Id::new("d"), 4), Some(3), "learned drift of -1");
        assert_eq!(old.find(Id::new("zz"), 0), None);
    }

    #[test]
    fn focus_steps_wrap_in_both_directions() {
        let t = table(&[("a", flag::FOCUS), ("b", 0), ("c", flag::FOCUS)]);
        let (a, c) = (Id::new("a"), Id::new("c"));
        assert_eq!(t.focus_step(None, true), Some(a));
        assert_eq!(t.focus_step(None, false), Some(c));
        assert_eq!(t.focus_step(Some(a), true), Some(c));
        assert_eq!(t.focus_step(Some(c), true), Some(a));
        assert_eq!(t.focus_step(Some(a), false), Some(c));
        assert_eq!(table(&[("a", 0)]).focus_step(None, true), None);
        assert_eq!(t.focus_step(Some(Id::new("gone")), true), Some(a));
    }

    #[test]
    fn hit_prefers_floats_then_later_nodes_and_respects_the_clip() {
        let mut t = table(&[
            ("under", flag::HIT),
            ("over", flag::HIT),
            ("float", flag::HIT | flag::FLOAT | flag::IN_FLOAT),
            ("late", flag::HIT),
        ]);
        let p = Point::new(5.0, 5.0);
        // the float sits before "late" in the array but above it
        assert_eq!(t.hit(p), Some(2));
        t.nodes[2].flags = 0;
        assert_eq!(t.hit(p), Some(3));
        t.nodes[3].clip = Rect::new(50.0, 50.0, 10.0, 10.0);
        assert_eq!(t.hit(p), Some(1), "later siblings are above earlier ones");
        assert_eq!(t.hit(Point::new(500.0, 5.0)), None);
    }
}
