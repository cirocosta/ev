//! The geometry table: what was on screen, node by node, for input,
//! drag and drop, the text input client and accessibility. It is a view of
//! the last committed frame's node array; nothing is copied.
//!
//! Every node of the frame is in it, whatever its role: id, role, label,
//! rectangle (window coordinates, logical pixels), declaring parent,
//! whether Tab reaches it, and the paint layer it was drawn in.

use ev_draw::geom::Rect;

use crate::id::Id;
use crate::node::{NONE, Node, Table, flag};
use crate::style::Role;

/// One node of the geometry table.
#[derive(Copy, Clone)]
pub struct GeoNode<'a> {
    node: &'a Node,
    table: &'a Table,
    index: usize,
}

impl<'a> GeoNode<'a> {
    /// The node's id, scope included.
    pub fn id(&self) -> Id {
        self.node.id
    }

    /// What the node is.
    pub fn role(&self) -> Role {
        self.node.role
    }

    /// The node's label: a label's text, a button's caption, or what the
    /// widget was given for accessibility.
    pub fn label(&self) -> &'a str {
        self.table.label(self.node)
    }

    /// The node's rectangle in the window.
    pub fn rect(&self) -> Rect {
        self.node.rect()
    }

    /// Position in declaration order.
    pub fn index(&self) -> usize {
        self.index
    }

    /// The declaring parent's index; `None` for the root.
    pub fn parent(&self) -> Option<usize> {
        (self.node.parent != NONE).then_some(self.node.parent as usize)
    }

    /// Whether Tab reaches the node.
    pub fn focusable(&self) -> bool {
        self.node.has(flag::FOCUS)
    }

    /// Whether the node is a pointer target.
    pub fn interactive(&self) -> bool {
        self.node.has(flag::HIT)
    }

    /// The paint layer (unit) the node belongs to, in declaration order.
    pub fn layer(&self) -> usize {
        self.node.unit as usize
    }
}

/// The nodes of the frame on screen, in declaration order.
#[derive(Copy, Clone)]
pub struct Geometry<'a> {
    table: &'a Table,
}

impl<'a> Geometry<'a> {
    pub(crate) fn new(table: &'a Table) -> Self {
        Self { table }
    }

    /// How many nodes the frame had, the implicit root included.
    pub fn len(&self) -> usize {
        self.table.nodes.len()
    }

    /// Whether no frame has been committed yet.
    pub fn is_empty(&self) -> bool {
        self.table.nodes.is_empty()
    }

    /// The node at `index` in declaration order.
    pub fn node(&self, index: usize) -> Option<GeoNode<'a>> {
        let node = self.table.nodes.get(index)?;
        Some(GeoNode {
            node,
            table: self.table,
            index,
        })
    }

    /// The node with this id (as returned in `Response::id`).
    pub fn get(&self, id: Id) -> Option<GeoNode<'a>> {
        self.node(self.table.find(id, 0)?)
    }

    /// The rectangle of the node with this id.
    pub fn rect(&self, id: Id) -> Option<Rect> {
        self.table.rect_of(id)
    }

    /// Every node, in declaration order.
    pub fn iter(&self) -> impl Iterator<Item = GeoNode<'a>> + '_ {
        (0..self.len()).filter_map(|i| self.node(i))
    }

    /// The topmost pointer target at `p`.
    pub fn hit(&self, p: ev_draw::geom::Point) -> Option<GeoNode<'a>> {
        self.node(self.table.hit(p)?)
    }
}
