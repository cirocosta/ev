//! Ordered split geometry. Leaves refer to placement, not resource owners.

use ev_draw::geom::{Point, Rect, Size};
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};

use super::{DEFAULT_WIDTH, Direction, MAX_WIDTH, MIN_WIDTH, Pane, PaneId};

pub(crate) const MAX_DEPTH: usize = 24;
const MIN_HEIGHT: f32 = 240.0;
const MAX_HEIGHT: f32 = 1600.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Axis {
    Horizontal,
    Vertical,
}

impl Axis {
    pub(crate) const BOTH: [Self; 2] = [Self::Horizontal, Self::Vertical];

    pub(crate) fn index(self) -> usize {
        usize::from(self == Self::Vertical)
    }

    pub(crate) fn along(self, size: Size) -> f32 {
        match self {
            Self::Horizontal => size.w,
            Self::Vertical => size.h,
        }
    }

    pub(crate) fn position(self, point: Point) -> f32 {
        match self {
            Self::Horizontal => point.x,
            Self::Vertical => point.y,
        }
    }

    pub(crate) fn rect(self, main: f32, cross: f32, extent: f32, breadth: f32) -> Rect {
        match self {
            Self::Horizontal => Rect::new(main, cross, extent, breadth),
            Self::Vertical => Rect::new(cross, main, breadth, extent),
        }
    }

    pub(crate) fn start(self, rect: Rect) -> f32 {
        self.position(Point::new(rect.x, rect.y))
    }

    pub(crate) fn extent(self, rect: Rect) -> f32 {
        self.along(Size::new(rect.w, rect.h))
    }

    pub(crate) fn cross(self) -> Self {
        Self::BOTH[1 - self.index()]
    }

    fn limits(self) -> (f32, f32) {
        match self {
            Self::Horizontal => (MIN_WIDTH, MAX_WIDTH),
            Self::Vertical => (MIN_HEIGHT, MAX_HEIGHT),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum SplitTree {
    Leaf(PaneId),
    Split {
        axis: Axis,
        children: Vec<(f32, Self)>,
    },
}

/// Consecutive leaves straddling a sibling boundary uniquely identify it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Boundary {
    pub axis: Axis,
    pub before: PaneId,
    pub after: PaneId,
}

#[derive(Clone, Copy)]
pub(crate) struct Divider {
    pub key: Boundary,
    pub line: Rect,
    pub before: f32,
    pub after: f32,
    pub min_before: f32,
    pub min_after: f32,
    pub max_before: f32,
    pub max_after: f32,
}

impl Divider {
    pub(crate) fn sizes(self, delta: f32) -> (f32, f32) {
        let total = self.before + self.after;
        // Do not jump if pixel rounding put a child just outside its limits.
        let low = self.min_before.max(total - self.max_after).min(self.before);
        let high = self.max_before.min(total - self.min_after).max(self.before);
        let before = (self.before + delta).clamp(low, high);
        (before, total - before)
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Cell {
    pub first: PaneId,
    pub last: PaneId,
    pub end: usize,
    pub axis: Option<Axis>,
    pub rect: Rect,
    limits: [(f32, f32); 2],
}

#[derive(Default)]
pub(crate) struct Layout {
    pub cells: Vec<Cell>,
    pub dividers: Vec<Divider>,
    pub size: Size,
    pane_rects: FxHashMap<PaneId, Rect>,
}

impl Layout {
    pub(crate) fn pane(&self, pane: PaneId) -> Option<Rect> {
        self.pane_rects.get(&pane).copied()
    }
}

impl SplitTree {
    pub(super) fn row(panes: &[Pane]) -> Self {
        if let [pane] = panes {
            return Self::Leaf(pane.id);
        }
        Self::Split {
            axis: Axis::Horizontal,
            children: panes
                .iter()
                .map(|pane| (pane.width, Self::Leaf(pane.id)))
                .collect(),
        }
    }

    pub(super) fn can_insert(&self, target: PaneId, axis: Axis, depth: usize) -> bool {
        match self {
            Self::Leaf(id) => *id == target && depth < MAX_DEPTH,
            Self::Split {
                axis: along,
                children,
            } => children.iter().any(|(_, child)| {
                (*along == axis && *child == Self::Leaf(target))
                    || child.can_insert(target, axis, depth + 1)
            }),
        }
    }

    pub(super) fn insert(
        &mut self,
        target: PaneId,
        new: PaneId,
        axis: Axis,
        side: Direction,
        half: Option<f32>,
        width: f32,
    ) -> bool {
        let (min, max) = axis.limits();
        let half = half.map(|extent| extent.clamp(min, max));
        let new = (half.unwrap_or(DEFAULT_WIDTH), Self::Leaf(new));
        self.insert_child(target, axis, side, half, width, &new)
    }

    fn insert_child(
        &mut self,
        target: PaneId,
        axis: Axis,
        side: Direction,
        half: Option<f32>,
        width: f32,
        new: &(f32, Self),
    ) -> bool {
        let after = usize::from(side == Direction::Next);
        match self {
            Self::Leaf(id) if *id == target => {
                let mut children = vec![(half.unwrap_or(width), Self::Leaf(*id))];
                children.insert(after, new.clone());
                *self = Self::Split { axis, children };
                true
            }
            Self::Leaf(_) => false,
            Self::Split {
                axis: along,
                children,
            } => {
                if *along == axis
                    && let Some(at) = children
                        .iter()
                        .position(|(_, child)| *child == Self::Leaf(target))
                {
                    if let Some(half) = half {
                        children[at].0 = half;
                    }
                    children.insert(at + after, new.clone());
                    return true;
                }
                children
                    .iter_mut()
                    .any(|(_, child)| child.insert_child(target, axis, side, half, width, new))
            }
        }
    }

    /// Reconcile persisted or live leaves, preserving a surviving branch's
    /// allocation in its parent even when it collapses to a single child.
    pub(crate) fn retain(&mut self, live: &mut impl FnMut(PaneId) -> Option<PaneId>) -> bool {
        match self {
            Self::Leaf(id) => {
                let Some(replacement) = live(*id) else {
                    return false;
                };
                *id = replacement;
                true
            }
            Self::Split { children, .. } => {
                children.retain_mut(|(_, child)| child.retain(live));
                if children.len() == 1 {
                    *self = children.pop().unwrap().1;
                }
                !matches!(self, Self::Split { children, .. } if children.is_empty())
            }
        }
    }

    pub(super) fn swap(&mut self, a: PaneId, b: PaneId) {
        match self {
            Self::Leaf(id) if *id == a => *id = b,
            Self::Leaf(id) if *id == b => *id = a,
            Self::Leaf(_) => {}
            Self::Split { children, .. } => {
                // In a legacy row, swapping panes also swaps their widths.
                let i = children
                    .iter()
                    .position(|(_, child)| *child == Self::Leaf(a));
                let j = children
                    .iter()
                    .position(|(_, child)| *child == Self::Leaf(b));
                if let (Some(i), Some(j)) = (i, j) {
                    children.swap(i, j);
                } else {
                    for (_, child) in children {
                        child.swap(a, b);
                    }
                }
            }
        }
    }

    pub(super) fn leaf_widths(&self, panes: &mut [Pane]) {
        if let Self::Split { axis, children } = self {
            for (extent, child) in children {
                if let Self::Leaf(id) = child
                    && *axis == Axis::Horizontal
                {
                    if let Some(pane) = panes.iter_mut().find(|pane| pane.id == *id) {
                        pane.width = extent.clamp(MIN_WIDTH, MAX_WIDTH);
                    }
                } else {
                    child.leaf_widths(panes);
                }
            }
        }
    }

    #[cfg(test)]
    pub(super) fn set_leaf_width(&mut self, id: PaneId, value: f32) {
        if let Self::Split { axis, children } = self {
            for (extent, child) in children {
                if *axis == Axis::Horizontal && *child == Self::Leaf(id) {
                    *extent = value;
                } else {
                    child.set_leaf_width(id, value);
                }
            }
        }
    }

    fn edge(&self, end: bool) -> PaneId {
        match self {
            Self::Leaf(id) => *id,
            Self::Split { children, .. } => children[if end { children.len() - 1 } else { 0 }]
                .1
                .edge(end),
        }
    }

    pub(super) fn resize(&mut self, key: Boundary, sizes: (f32, f32)) -> bool {
        let Self::Split { axis, children } = self else {
            return false;
        };
        if *axis == key.axis
            && let Some(at) = children.windows(2).position(|pair| {
                pair[0].1.edge(true) == key.before && pair[1].1.edge(false) == key.after
            })
        {
            children[at].0 = sizes.0;
            children[at + 1].0 = sizes.1;
            return true;
        }
        children
            .iter_mut()
            .any(|(_, child)| child.resize(key, sizes))
    }

    pub(super) fn freeze(&mut self, cells: &[Cell], at: usize) {
        if let Self::Split { axis, children } = self {
            let mut next = at + 1;
            for (extent, child) in children {
                let cell = cells[next];
                *extent = axis.extent(cell.rect);
                child.freeze(cells, next);
                next = cell.end;
            }
        }
    }

    pub(super) fn matches(&self, cells: &[Cell], at: usize) -> bool {
        let Some(cell) = cells.get(at) else {
            return false;
        };
        match self {
            Self::Leaf(id) => cell.axis.is_none() && cell.first == *id,
            Self::Split { axis, children } => {
                let mut next = at + 1;
                cell.axis == Some(*axis)
                    && children.iter().all(|(_, child)| {
                        if !child.matches(cells, next) {
                            return false;
                        }
                        next = cells[next].end;
                        true
                    })
                    && next == cell.end
            }
        }
    }

    fn measure(&self, cells: &mut Vec<Cell>) -> Cell {
        let at = cells.len();
        let first = self.edge(false);
        let last = self.edge(true);
        cells.push(Cell {
            first,
            last,
            end: at + 1,
            axis: None,
            rect: Rect::default(),
            limits: [Axis::Horizontal.limits(), Axis::Vertical.limits()],
        });
        if let Self::Split { axis, children } = self {
            let mut limits = [(0.0_f32, 0.0_f32); 2];
            for (_, child) in children {
                let cell = child.measure(cells);
                for dir in Axis::BOTH {
                    let (min, max) = cell.limits[dir.index()];
                    let acc = &mut limits[dir.index()];
                    if dir == *axis {
                        acc.0 += min;
                        acc.1 += max;
                    } else {
                        acc.0 = acc.0.max(min);
                        acc.1 = acc.1.max(max);
                    }
                }
            }
            cells[at].end = cells.len();
            cells[at].axis = Some(*axis);
            cells[at].limits = limits;
        }
        cells[at]
    }

    pub(super) fn solve(&self, viewport: Size, scale: f32, out: &mut Layout) {
        out.cells.clear();
        out.dividers.clear();
        out.pane_rects.clear();
        let root = self.measure(&mut out.cells);
        let snap = |value: f32| (value * scale).round() / scale;
        let extent = |axis: Axis| {
            let available = axis.along(viewport).max(0.0);
            let (min, max) = root.limits[axis.index()];
            if root.axis == Some(axis) {
                snap(available.clamp(min, max))
            } else if root.axis.is_some() {
                snap(available.max(min))
            } else {
                available
            }
        };
        out.size = Size::new(extent(Axis::Horizontal), extent(Axis::Vertical));
        self.position(0, Rect::new(0.0, 0.0, out.size.w, out.size.h), &snap, out);
    }

    #[allow(clippy::cast_precision_loss)] // pane counts fit in f32
    fn position(&self, at: usize, rect: Rect, snap: &impl Fn(f32) -> f32, out: &mut Layout) {
        out.cells[at].rect = rect;
        let Self::Split { axis, children } = self else {
            out.pane_rects.insert(out.cells[at].first, rect);
            return;
        };
        let axis = *axis;
        let cross = axis.cross();
        let available = axis.extent(rect);
        let scan = |out: &Layout, visit: &mut dyn FnMut(usize, f32, f32, f32)| {
            let mut next = at + 1;
            for (extent, _) in children {
                let cell = out.cells[next];
                let (min, max) = cell.limits[axis.index()];
                visit(next, extent.clamp(min, max), min, max);
                next = cell.end;
            }
        };
        let mut preferred = 0.0;
        let mut minimum = 0.0;
        scan(out, &mut |_, want, min, _| {
            preferred += want;
            minimum += min;
        });
        let fraction = if available < preferred && preferred > minimum {
            ((available - minimum) / (preferred - minimum)).max(0.0)
        } else {
            1.0
        };
        let mut growth = 0.0;
        let mut extra = (available - preferred).max(0.0);
        while extra > 0.0 {
            let mut free = 0;
            let mut room = f32::INFINITY;
            scan(out, &mut |_, want, _, max| {
                if max - want > growth {
                    free += 1;
                    room = room.min(max - want - growth);
                }
            });
            if free == 0 {
                break;
            }
            let share = extra / free as f32;
            let next = growth + share.min(room);
            if next <= growth {
                break;
            }
            growth = next;
            if share <= room {
                extra = 0.0;
            } else {
                extra -= room * free as f32;
            }
        }
        // A branch used across its parent's axis must fill that allocation.
        let spill = extra / children.len() as f32;
        let mut edge = axis.start(rect);
        let end = edge + available;
        let y = cross.start(rect);
        let breadth = cross.extent(rect);
        let mut next = at + 1;
        let mut previous: Option<(Cell, f32)> = None;
        for (i, (extent, child)) in children.iter().enumerate() {
            let cell = out.cells[next];
            let (min, max) = cell.limits[axis.index()];
            let want = extent.clamp(min, max);
            let start = snap(edge);
            edge += min + (want - min) * fraction + growth.min(max - want) + spill;
            let end = if i + 1 == children.len() {
                end
            } else {
                snap(edge).min(end)
            };
            let size = (end - start).max(0.0);
            if let Some((before, extent)) = previous {
                let (min_before, max_before) = before.limits[axis.index()];
                out.dividers.push(Divider {
                    key: Boundary {
                        axis,
                        before: before.last,
                        after: cell.first,
                    },
                    line: axis.rect(start, y, 0.0, breadth),
                    before: extent,
                    after: size,
                    min_before,
                    min_after: min,
                    max_before,
                    max_after: max,
                });
            }
            child.position(next, axis.rect(start, y, size, breadth), snap, out);
            previous = Some((cell, size));
            next = cell.end;
        }
    }
}
