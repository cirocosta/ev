//! Placement and selection of resources whose owners live outside the panes.
//!
//! Serials name owners, never positions in their registries. Moving or merging
//! changes only this arrangement; the caller releases an owner only on close.

mod tree;

use ev_draw::geom::Size;
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
pub(crate) use tree::{Axis, Divider, Layout, MAX_DEPTH, SplitTree};

/// A runtime resource in the window's session tabs or view registry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Resource {
    Session(u64),
    View(u64),
    /// A page the window owns rather than a session: Home's new-session
    /// draft or Settings ([`crate::pages`]).
    Page(u64),
}

/// A pane's identity, stable when its position changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PaneId(u64);

impl PaneId {
    pub fn serial(self) -> u64 {
        self.0
    }
}

/// Which adjacent pane or edge a command targets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Previous,
    Next,
}

pub const MIN_WIDTH: f32 = 400.0;
pub const DEFAULT_WIDTH: f32 = 560.0;
pub const MAX_WIDTH: f32 = 1600.0;

/// One pane, including its selection even when it is outside the viewport.
#[derive(Debug, Clone)]
pub struct Pane {
    id: PaneId,
    tabs: Vec<Resource>,
    selected: Option<Resource>,
    width: f32,
}

impl Pane {
    pub fn id(&self) -> PaneId {
        self.id
    }

    pub fn tabs(&self) -> &[Resource] {
        &self.tabs
    }

    pub fn selected(&self) -> Option<Resource> {
        self.selected
    }

    pub fn width(&self) -> f32 {
        self.width
    }

    fn remove(&mut self, resource: Resource) {
        let Some(at) = self.tabs.iter().position(|tab| *tab == resource) else {
            return;
        };
        self.tabs.remove(at);
        if self.selected == Some(resource) {
            self.selected = self
                .tabs
                .get(at.min(self.tabs.len().saturating_sub(1)))
                .copied();
        }
    }
}

/// The sole authority for tab membership, selection and command targeting.
/// There is one placement per resource and one empty pane when none remain.
#[derive(Clone)]
pub struct Arrangement {
    panes: Vec<Pane>,
    indices: FxHashMap<PaneId, usize>,
    command: PaneId,
    next_id: u64,
    reserved: Vec<u64>,
    tree: SplitTree,
    layout_revision: u64,
}

impl Default for Arrangement {
    fn default() -> Self {
        Self {
            panes: vec![Pane {
                id: PaneId(1),
                tabs: Vec::new(),
                selected: None,
                width: DEFAULT_WIDTH,
            }],
            indices: [(PaneId(1), 0)].into_iter().collect(),
            command: PaneId(1),
            next_id: 2,
            reserved: Vec::new(),
            tree: SplitTree::Leaf(PaneId(1)),
            layout_revision: 0,
        }
    }
}

impl Arrangement {
    pub(crate) fn layout_revision(&self) -> u64 {
        self.layout_revision
    }

    pub(crate) fn layout(&self, viewport: Size, scale: f32, out: &mut Layout) {
        self.tree.solve(viewport, scale, out);
    }

    pub(crate) fn freeze(&mut self, layout: &Layout) -> bool {
        if !self.tree.matches(&layout.cells, 0) {
            return false;
        }
        self.tree.freeze(&layout.cells, 0);
        self.sync_widths();
        true
    }

    pub(crate) fn resize(&mut self, divider: Divider, delta: f32) -> bool {
        let changed = self.tree.resize(divider.key, divider.sizes(delta));
        if changed {
            self.sync_widths();
        }
        changed
    }

    pub(crate) fn tree(&self) -> &SplitTree {
        &self.tree
    }

    pub(crate) fn restore_tree(&mut self, mut tree: SplitTree, restored: &[(u64, PaneId)]) {
        let mut order = Vec::new();
        if !tree.retain(&mut |id| {
            let (_, id) = restored
                .iter()
                .find(|(original, _)| *original == id.serial())?;
            order.push(*id);
            Some(*id)
        }) {
            return;
        }
        // A fallback column that used to contain only opaque tabs has no
        // leaf. Put it beside the known tree, not in place of that tree.
        let mut fallback = Vec::new();
        for pane in &self.panes {
            if !order.contains(&pane.id) {
                order.push(pane.id);
                fallback.push((pane.width, SplitTree::Leaf(pane.id)));
            }
        }
        if !fallback.is_empty() {
            if let SplitTree::Split {
                axis: Axis::Horizontal,
                children,
            } = &mut tree
            {
                children.extend(fallback);
            } else {
                let width = self.pane(order[0]).expect("restored leaf").width;
                fallback.insert(0, (width, tree));
                tree = SplitTree::Split {
                    axis: Axis::Horizontal,
                    children: fallback,
                };
            }
        }
        self.panes
            .sort_by_key(|pane| order.iter().position(|id| *id == pane.id));
        self.reindex();
        self.tree = tree;
        self.sync_widths();
    }

    fn prune(&mut self) {
        self.reindex();
        self.tree
            .retain(&mut |id| self.indices.contains_key(&id).then_some(id));
        self.sync_widths();
    }

    fn sync_widths(&mut self) {
        self.tree.leaf_widths(&mut self.panes);
        self.layout_revision = self.layout_revision.wrapping_add(1);
    }

    fn reindex(&mut self) {
        self.indices.clear();
        self.indices.extend(
            self.panes
                .iter()
                .enumerate()
                .map(|(index, pane)| (pane.id, index)),
        );
    }

    /// Restores validated columns; unresolved resources stay outside this model.
    pub(crate) fn restore(
        &mut self,
        columns: Vec<(u64, Vec<Resource>, Option<Resource>, f32)>,
        focused: Option<Resource>,
        reserved: Vec<u64>,
    ) -> Vec<(u64, PaneId)> {
        let mut restored = Vec::new();
        let mut panes = Vec::new();
        let mut used = Vec::new();
        let mut next = 1;
        let fresh = |next: &mut u64, panes: &[Pane]| {
            while reserved.contains(next) || panes.iter().any(|pane| pane.id.0 == *next) {
                *next = next.checked_add(1).unwrap_or(1);
            }
            let id = *next;
            *next = next.checked_add(1).unwrap_or(1);
            id
        };
        for (id, tabs, selected, width) in columns {
            let tabs: Vec<_> = tabs
                .into_iter()
                .filter(|resource| {
                    if used.contains(resource) {
                        false
                    } else {
                        used.push(*resource);
                        true
                    }
                })
                .collect();
            if tabs.is_empty() {
                continue;
            }
            let original = id;
            let id = if id > 0 && id < u64::MAX && !panes.iter().any(|pane: &Pane| pane.id.0 == id)
            {
                id
            } else {
                fresh(&mut next, &panes)
            };

            let selected = selected
                .filter(|resource| tabs.contains(resource))
                .or_else(|| tabs.first().copied());
            restored.push((original, PaneId(id)));
            panes.push(Pane {
                id: PaneId(id),
                tabs,
                selected,
                width: if width.is_finite() {
                    width.clamp(MIN_WIDTH, MAX_WIDTH)
                } else {
                    DEFAULT_WIDTH
                },
            });
        }
        let layout_revision = self.layout_revision.wrapping_add(1);
        if panes.is_empty() {
            *self = Self::default();
            self.panes[0].id = PaneId(fresh(&mut next, &[]));
        } else {
            self.panes = panes;
        }
        self.tree = SplitTree::row(&self.panes);
        self.layout_revision = layout_revision;
        self.reindex();
        self.next_id = next;
        self.reserved = reserved;
        self.command = focused
            .and_then(|resource| self.placement(resource))
            .unwrap_or(self.panes[0].id);
        if let Some(resource) = focused {
            self.select(resource);
        }
        restored
    }

    /// Moves within the current strip, clamping at either edge.
    pub fn reorder(&mut self, resource: Resource, direction: Direction) {
        let Some(pane) = self
            .panes
            .iter_mut()
            .find(|pane| pane.tabs.contains(&resource))
        else {
            return;
        };
        let at = pane.tabs.iter().position(|tab| *tab == resource).unwrap();
        let next = match direction {
            Direction::Previous => at.saturating_sub(1),
            Direction::Next => (at + 1).min(pane.tabs.len() - 1),
        };
        pane.tabs.swap(at, next);
    }

    pub(crate) fn next_serial(&self) -> u64 {
        self.reserved
            .iter()
            .copied()
            .chain(self.panes.iter().map(|pane| pane.id.0))
            .filter(|id| *id < u64::MAX - 1)
            .max()
            .unwrap_or(0)
            .checked_add(1)
            .unwrap_or(self.next_id)
    }

    pub fn panes(&self) -> &[Pane] {
        &self.panes
    }

    pub fn command(&self) -> PaneId {
        self.command
    }

    pub fn pane(&self, id: PaneId) -> Option<&Pane> {
        self.index(id).map(|index| &self.panes[index])
    }

    pub fn placement(&self, resource: Resource) -> Option<PaneId> {
        self.panes
            .iter()
            .find(|pane| pane.tabs.contains(&resource))
            .map(|pane| pane.id)
    }

    /// Registers a newly owned resource without changing command focus.
    pub fn insert_after(
        &mut self,
        target: PaneId,
        resource: Resource,
        after: Option<Resource>,
    ) -> bool {
        let Some(at) = self.index(target) else {
            return false;
        };
        if self.placement(resource).is_some() {
            return false;
        }
        let pane = &mut self.panes[at];
        let position = after
            .and_then(|after| pane.tabs.iter().position(|tab| *tab == after))
            .map_or(pane.tabs.len(), |at| at + 1);
        pane.tabs.insert(position, resource);
        pane.selected = pane.selected.or(Some(resource));
        true
    }

    /// Selected resources in all panes, including panes outside the viewport.
    pub fn selected(&self) -> impl Iterator<Item = Resource> + '_ {
        self.panes.iter().filter_map(|pane| pane.selected)
    }

    pub fn focus(&mut self, id: PaneId) -> bool {
        if self.pane(id).is_none() {
            return false;
        }
        self.command = id;
        true
    }

    pub fn select(&mut self, resource: Resource) -> bool {
        let Some(id) = self.placement(resource) else {
            return false;
        };
        let at = self.index(id).expect("placed pane");
        self.panes[at].selected = Some(resource);
        self.command = id;
        true
    }

    /// Changes a pane's selection without taking command focus.
    pub fn select_in(&mut self, pane: PaneId, resource: Resource) -> bool {
        let Some(at) = self.index(pane) else {
            return false;
        };
        if !self.panes[at].tabs.contains(&resource) {
            return false;
        }
        self.panes[at].selected = Some(resource);
        true
    }

    /// Ordinary open focuses an existing placement; a new resource appends to
    /// its originating pane. A stale origin rejects either operation.
    pub fn open(&mut self, origin: PaneId, resource: Resource) -> bool {
        if self.index(origin).is_none() {
            return false;
        }
        if self.select(resource) {
            return true;
        }
        self.place(origin, resource)
    }

    /// Explicitly relocates a resource to the end of a pane and selects it.
    pub fn place(&mut self, target: PaneId, resource: Resource) -> bool {
        if self.index(target).is_none() {
            return false;
        }
        if self.placement(resource) == Some(target) {
            return self.select(resource);
        }
        self.detach(resource);
        let at = self.index(target).expect("target is not the empty source");
        self.panes[at].tabs.push(resource);
        self.panes[at].selected = Some(resource);
        self.panes.retain(|pane| !pane.tabs.is_empty());
        self.prune();
        self.command = target;
        true
    }

    /// Transfers placement of a live resource between two presentations.
    /// The registries are not touched. A stale source or destination leaves
    /// both arrangements unchanged, including their command selections.
    pub fn transfer_tab(
        &mut self,
        source: PaneId,
        destination: &mut Self,
        target: PaneId,
        resource: Resource,
        before: Option<Resource>,
    ) -> bool {
        if self.placement(resource) != Some(source) || destination.placement(resource).is_some() {
            return false;
        }
        let Some((pane, slot)) = destination.insertion_slot(target, before) else {
            return false;
        };
        self.detach(resource);
        let pane = &mut destination.panes[pane];
        pane.tabs.insert(slot, resource);
        pane.selected = Some(resource);
        destination.command = target;
        true
    }

    fn insertion_slot(&self, target: PaneId, before: Option<Resource>) -> Option<(usize, usize)> {
        let at = self.index(target)?;
        let tabs = &self.panes[at].tabs;
        let slot = match before {
            Some(next) => tabs.iter().position(|tab| *tab == next)?,
            None => tabs.len(),
        };
        Some((at, slot))
    }

    /// Moves a live tab before a stable neighbor, or to the strip's end.
    /// A stale neighbor rejects the drop without changing placement or focus.
    pub(crate) fn insert_tab(
        &mut self,
        target: PaneId,
        resource: Resource,
        before: Option<Resource>,
    ) -> bool {
        let Some(source) = self.placement(resource) else {
            return false;
        };
        if before == Some(resource) || self.insertion_slot(target, before).is_none() {
            return false;
        }
        if source != target {
            self.place(target, resource);
        }
        let (at, to) = self.insertion_slot(target, before).expect("validated slot");
        let tabs = &mut self.panes[at].tabs;
        let from = tabs
            .iter()
            .position(|tab| *tab == resource)
            .expect("placed tab");
        let to = to - usize::from(from < to);
        if from != to {
            tabs.remove(from);
            tabs.insert(to, resource);
        }
        self.select(resource);
        true
    }

    /// Moves or opens beside the originating pane: the next pane, or a new
    /// pane when the origin is last. Empty sources then disappear.
    pub fn beside(&mut self, origin: PaneId, resource: Resource) -> Option<PaneId> {
        let at = self.index(origin)?;
        let target = if at + 1 < self.panes.len() {
            self.panes[at + 1].id
        } else {
            self.insert(origin, Axis::Horizontal, Direction::Next, None)?
        };
        self.place(target, resource);
        Some(target)
    }

    /// Opens a new resource to the right without replacing the keyboard target.
    /// An already open resource stays where it is; a closed source falls
    /// back to a background tab in the command pane.
    pub(crate) fn open_fork(&mut self, source: Option<Resource>, resource: Resource) {
        if self.placement(resource).is_some() {
            return;
        }
        let target = if let Some(at) = source
            .and_then(|source| self.placement(source))
            .and_then(|pane| self.index(pane))
        {
            if let Some(pane) = self.panes.get(at + 1) {
                pane.id
            } else {
                let origin = self.panes[at].id;
                self.insert(origin, Axis::Horizontal, Direction::Next, None)
                    .unwrap_or(origin)
            }
        } else {
            self.command
        };
        self.insert_after(target, resource, None);
        if target != self.command {
            self.select_in(target, resource);
        }
    }

    /// Splits a leaf, using the extent of the presentation that received Up.
    pub(crate) fn split_on(
        &mut self,
        origin: PaneId,
        resource: Resource,
        axis: Axis,
        side: Direction,
        extent: f32,
    ) -> Option<PaneId> {
        if !self.can_split(origin, resource, axis) {
            return None;
        }
        let target = self.insert(origin, axis, side, Some(extent * 0.5))?;
        self.place(target, resource);
        Some(target)
    }

    pub(crate) fn can_split(&self, origin: PaneId, resource: Resource, axis: Axis) -> bool {
        !self.lone_tab(origin, resource) && self.tree.can_insert(origin, axis, 0)
    }

    #[cfg(test)]
    fn split(&mut self, origin: PaneId, resource: Resource, side: Direction) -> Option<PaneId> {
        if self.lone_tab(origin, resource) {
            return Some(origin);
        }
        self.split_on(
            origin,
            resource,
            Axis::Horizontal,
            side,
            self.pane(origin)?.width,
        )
    }

    /// Moves a tab one pane over, wrapping at the ends. With one pane, creates
    /// its neighbor; removing an empty source still leaves just one pane.
    pub fn move_tab(&mut self, resource: Resource, direction: Direction) -> Option<PaneId> {
        let origin = self.placement(resource)?;
        let at = self.index(origin)?;
        let target = if self.panes.len() == 1 {
            self.insert(origin, Axis::Horizontal, direction, None)?
        } else {
            self.panes[self.neighbor(at, direction)].id
        };
        self.place(target, resource);
        Some(target)
    }

    pub fn focus_step(&mut self, direction: Direction) {
        let at = self.index(self.command).expect("command pane exists");
        self.command = self.panes[self.neighbor(at, direction)].id;
    }

    /// Traverses tabs across pane boundaries, retaining all other selections.
    pub fn tab_step(&mut self, direction: Direction) {
        let at = self.index(self.command).expect("command pane exists");
        let pane = &self.panes[at];
        let Some(selected) = pane.selected else {
            return;
        };
        let tab = pane
            .tabs
            .iter()
            .position(|tab| *tab == selected)
            .expect("selected member");
        let next = match direction {
            Direction::Next if tab + 1 < pane.tabs.len() => pane.tabs[tab + 1],
            Direction::Previous if tab > 0 => pane.tabs[tab - 1],
            _ => {
                let next = &self.panes[self.neighbor(at, direction)];
                match direction {
                    Direction::Next => next.tabs[0],
                    Direction::Previous => *next.tabs.last().expect("nonempty pane"),
                }
            }
        };
        self.select(next);
    }

    /// Swaps whole panes, preserving each identity, selection and width.
    pub fn swap(&mut self, origin: PaneId, direction: Direction) -> bool {
        let Some(at) = self.index(origin) else {
            return false;
        };
        let next = self.neighbor(at, direction);
        self.tree.swap(origin, self.panes[next].id);
        self.panes.swap(at, next);
        self.reindex();
        self.sync_widths();
        true
    }

    /// Appends all tabs to the neighbor and keeps the source selection active.
    /// The caller must not close or release any of their owners.
    pub fn merge(&mut self, origin: PaneId) -> Option<PaneId> {
        let at = self.index(origin)?;
        if self.panes.len() == 1 {
            return Some(origin);
        }
        let next = if at + 1 < self.panes.len() {
            at + 1
        } else {
            at - 1
        };
        let target = self.panes[next].id;
        let mut source = self.panes.remove(at);
        self.prune();
        let next = self.index(target).expect("neighbor remains");
        self.panes[next].tabs.append(&mut source.tabs);
        self.panes[next].selected = source.selected.or(self.panes[next].selected);
        self.command = target;
        Some(target)
    }

    /// Puts `new` where `old` is, in the same pane and position, selected
    /// if `old` was: a Home tab becoming the session it started. When
    /// `new` is already placed, `old` only leaves and that is false.
    pub fn replace(&mut self, old: Resource, new: Resource) -> bool {
        let Some(id) = self.placement(old) else {
            return false;
        };
        if self.placement(new).is_some() {
            self.detach(old);
            return false;
        }
        let at = self.index(id).expect("placed pane");
        let pane = &mut self.panes[at];
        if let Some(slot) = pane.tabs.iter_mut().find(|tab| **tab == old) {
            *slot = new;
        }
        if pane.selected == Some(old) {
            pane.selected = Some(new);
        }
        true
    }

    /// Removes placement after the caller has accepted the resource's close.
    pub fn remove(&mut self, resource: Resource) -> bool {
        if self.placement(resource).is_none() {
            return false;
        }
        self.detach(resource);
        true
    }

    #[cfg(test)]
    fn set_width(&mut self, id: PaneId, width: f32) -> bool {
        let Some(at) = self.index(id) else {
            return false;
        };
        if !width.is_finite() {
            return false;
        }
        self.panes[at].width = width.clamp(MIN_WIDTH, MAX_WIDTH);
        self.tree.set_leaf_width(id, self.panes[at].width);
        self.layout_revision = self.layout_revision.wrapping_add(1);
        true
    }

    fn index(&self, id: PaneId) -> Option<usize> {
        self.indices.get(&id).copied()
    }

    fn neighbor(&self, at: usize, direction: Direction) -> usize {
        match direction {
            Direction::Next => (at + 1) % self.panes.len(),
            Direction::Previous => (at + self.panes.len() - 1) % self.panes.len(),
        }
    }

    fn lone_tab(&self, origin: PaneId, resource: Resource) -> bool {
        self.pane(origin)
            .is_some_and(|pane| pane.tabs == [resource])
    }

    fn insert(
        &mut self,
        origin: PaneId,
        axis: Axis,
        side: Direction,
        half: Option<f32>,
    ) -> Option<PaneId> {
        let at = self.index(origin)?;
        if !self.tree.can_insert(origin, axis, 0) {
            return None;
        }
        while self.reserved.contains(&self.next_id)
            || self.panes.iter().any(|pane| pane.id.0 == self.next_id)
        {
            self.next_id = self.next_id.checked_add(1).unwrap_or(1);
        }
        let id = PaneId(self.next_id);
        self.next_id = self.next_id.checked_add(1).unwrap_or(1);
        let existing = self.panes[at].width;
        self.tree.insert(origin, id, axis, side, half, existing);
        self.panes.insert(
            at + usize::from(side == Direction::Next),
            Pane {
                id,
                tabs: Vec::new(),
                selected: None,
                width: if axis == Axis::Horizontal {
                    DEFAULT_WIDTH
                } else {
                    existing
                },
            },
        );
        self.reindex();
        self.sync_widths();
        Some(id)
    }

    fn detach(&mut self, resource: Resource) {
        let Some(origin) = self.placement(resource) else {
            return;
        };
        let at = self.index(origin).expect("placed pane");
        self.panes[at].remove(resource);
        if self.panes[at].tabs.is_empty() && self.panes.len() > 1 {
            self.panes.remove(at);
            self.prune();
            if self.command == origin {
                self.command = self.panes[at.min(self.panes.len() - 1)].id;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transfer_revalidates_and_inserts_once_before_the_presented_neighbor() {
        let mut source = Arrangement::default();
        let mut destination = Arrangement::default();
        let [moving, neighbor, stale] = [1, 2, 3].map(Resource::Session);
        let origin = source.command();
        let target = destination.command();
        assert!(source.open(origin, moving));
        assert!(destination.open(target, neighbor));
        assert!(!source.transfer_tab(origin, &mut destination, target, moving, Some(stale)));
        assert_eq!(source.pane(origin).unwrap().selected(), Some(moving));
        assert_eq!(destination.pane(target).unwrap().tabs(), [neighbor]);
        assert!(source.transfer_tab(origin, &mut destination, target, moving, Some(neighbor)));
        assert!(!source.transfer_tab(origin, &mut destination, target, moving, None));
        assert!(source.pane(origin).unwrap().tabs().is_empty());
        let pane = destination.pane(target).unwrap();
        assert_eq!(pane.tabs(), [moving, neighbor]);
        assert_eq!(pane.selected(), Some(moving));
        assert!(destination.transfer_tab(target, &mut source, origin, moving, None));
        assert_eq!(source.pane(origin).unwrap().tabs(), [moving]);
        assert_eq!(destination.pane(target).unwrap().selected(), Some(neighbor));
    }

    #[test]
    fn mixed_tree_resizes_only_siblings_then_prunes_the_stack() {
        let mut panes = Arrangement::default();
        let left = panes.command();
        let [a, b, c, d] = [1, 2, 3, 4].map(Resource::Session);
        panes.open(left, a);
        panes.open(left, b);
        panes.open(left, c);
        let right = panes
            .split_on(left, c, Axis::Horizontal, Direction::Next, 1200.0)
            .unwrap();
        let bottom = panes
            .split_on(left, b, Axis::Vertical, Direction::Next, 800.0)
            .unwrap();
        let last = panes
            .split_on(bottom, d, Axis::Vertical, Direction::Next, 480.0)
            .unwrap();
        let mut layout = Layout::default();
        let size = Size::new(1200.0, 1000.0);
        panes.layout(size, 2.0, &mut layout);
        let right_before = layout.pane(right).unwrap();
        let last_before = layout.pane(last).unwrap();
        let divider = *layout
            .dividers
            .iter()
            .find(|split| split.key.before == left && split.key.after == bottom)
            .unwrap();
        assert!(panes.freeze(&layout));
        assert!(panes.resize(divider, 40.0));
        panes.layout(size, 2.0, &mut layout);
        assert_eq!(layout.pane(left).unwrap().h, divider.before + 40.0);
        assert_eq!(layout.pane(right), Some(right_before));
        assert_eq!(layout.pane(last), Some(last_before));
        panes.focus(left);
        panes.focus_step(Direction::Next);
        assert_eq!(panes.command(), bottom);
        panes.remove(b);
        panes.remove(d);
        panes.layout(Size::new(550.0, 320.0), 2.0, &mut layout);
        assert_eq!(layout.size, Size::new(800.0, 320.0));
        assert_eq!(panes.placement(a), Some(left));
        assert_eq!(panes.placement(c), Some(right));
        assert_eq!(layout.dividers.len(), 1);
        assert_eq!(layout.dividers[0].key.axis, Axis::Horizontal);
    }

    #[test]
    fn fork_opens_on_the_right_without_replacing_the_keyboard_target() {
        let mut panes = Arrangement::default();
        let left = panes.command();
        let [source, first, second, third, fallback] = [1, 2, 3, 4, 5].map(Resource::Session);
        panes.open(left, source);
        panes.open_fork(Some(source), first);
        let right = panes.placement(first).unwrap();
        assert_eq!(panes.panes()[1].id(), right);
        assert_eq!(panes.command(), left);
        assert_eq!(panes.pane(left).unwrap().selected(), Some(source));
        panes.open_fork(Some(source), second);
        assert_eq!(panes.pane(right).unwrap().selected(), Some(second));
        panes.focus(right);
        panes.open_fork(Some(source), third);
        assert_eq!(panes.pane(right).unwrap().tabs(), [first, second, third]);
        assert_eq!(panes.pane(right).unwrap().selected(), Some(second));
        assert_eq!(panes.command(), right);
        panes.open_fork(Some(second), first);
        assert_eq!(panes.panes().len(), 2, "retry does not move an open fork");
        panes.remove(source);
        panes.open_fork(None, fallback);
        assert_eq!(panes.placement(fallback), Some(right));
        assert_eq!(panes.pane(right).unwrap().selected(), Some(second));
    }

    #[test]
    fn moves_merge_and_swap_preserve_owners_and_independent_selections() {
        let mut panes = Arrangement::default();
        let (a, b, file, terminal) = (
            Resource::Session(1),
            Resource::Session(2),
            Resource::View(1),
            Resource::View(2),
        );
        let first = panes.beside(panes.command(), a).unwrap();
        assert_eq!(panes.panes().len(), 1, "empty-window pane is replaced");
        panes.open(first, file);
        let second = panes.beside(first, b).unwrap();
        panes.open(second, terminal);
        assert_eq!(panes.selected().collect::<Vec<_>>(), [file, terminal]);
        panes.open(first, b);
        assert_eq!(
            panes.command(),
            second,
            "opening focuses existing placement"
        );
        panes.move_tab(file, Direction::Next);
        assert_eq!(panes.pane(first).unwrap().selected(), Some(a));
        assert_eq!(panes.pane(second).unwrap().tabs(), [b, terminal, file]);
        let c = Resource::Session(3);
        let last = panes.beside(second, c).unwrap();
        panes.select(a);
        assert_eq!(
            panes.merge(last),
            Some(second),
            "last merges into previous, not first"
        );
        assert_eq!(panes.pane(second).unwrap().selected(), Some(c));
        assert_eq!(panes.command(), second, "merge honors its captured origin");
        panes.select(file);
        panes.swap(second, Direction::Next);
        assert_eq!(panes.panes()[0].id(), second);
        assert_eq!(panes.command(), second);
        panes.merge(second);
        assert_eq!(panes.pane(first).unwrap().tabs(), [a, b, terminal, file, c]);
        assert_eq!(panes.pane(first).unwrap().selected(), Some(file));
        assert_eq!(panes.command(), first);
        assert!(
            !panes.open(second, Resource::View(9)),
            "stale origins cannot open"
        );
        panes.reorder(file, Direction::Previous);
        assert_eq!(panes.pane(first).unwrap().tabs(), [a, b, file, terminal, c]);
        panes.reorder(a, Direction::Previous);
        panes.reorder(c, Direction::Next);
        assert_eq!(panes.pane(first).unwrap().selected(), Some(file));
        assert_eq!(panes.pane(first).unwrap().tabs(), [a, b, file, terminal, c]);
        for resource in [a, b, file, terminal, c] {
            assert!(panes.remove(resource));
        }
        assert_eq!(panes.panes().len(), 1);
        assert!(panes.selected().next().is_none());
        assert_eq!(panes.command(), first);
    }

    #[test]
    fn navigation_wraps_and_empty_sources_disappear_without_reusing_ids() {
        let mut panes = Arrangement::default();
        let first = panes.command();
        let (a, b, c) = (
            Resource::Session(1),
            Resource::Session(2),
            Resource::Session(3),
        );
        panes.open(first, a);
        assert_eq!(panes.split(first, a, Direction::Next), Some(first));
        panes.open(first, b);
        let second = panes.move_tab(b, Direction::Previous).unwrap();
        assert_eq!(panes.panes()[0].id(), second);
        panes.tab_step(Direction::Previous);
        assert_eq!(panes.command(), first);
        panes.focus_step(Direction::Next);
        assert_eq!(panes.command(), second);
        panes.move_tab(b, Direction::Previous);
        assert!(panes.pane(second).is_none());
        assert_eq!(panes.pane(first).unwrap().tabs(), [a, b]);
        let third = panes.beside(first, c).unwrap();
        assert_ne!(second, third);
        assert!(!panes.place(second, a));
        assert_eq!(panes.placement(a), Some(first));
        panes.place(third, a);
        panes.place(third, b);
        assert!(panes.pane(first).is_none());
        assert_eq!(panes.pane(third).unwrap().tabs(), [c, a, b]);
        panes.set_width(third, 1200.0);
        let left = panes.split(third, a, Direction::Previous).unwrap();
        assert_eq!(panes.pane(third).unwrap().selected(), Some(b));
        assert_eq!(panes.command(), left);
        assert_eq!(
            (
                panes.pane(left).unwrap().width(),
                panes.pane(third).unwrap().width()
            ),
            (600.0, 600.0)
        );
        let right = panes.split(third, b, Direction::Next).unwrap();
        assert_eq!(panes.pane(third).unwrap().selected(), Some(c));
        assert_eq!(panes.command(), right);
        assert_eq!(
            (
                panes.pane(third).unwrap().width(),
                panes.pane(right).unwrap().width()
            ),
            (MIN_WIDTH, MIN_WIDTH)
        );
        assert_eq!(
            panes
                .panes()
                .iter()
                .flat_map(|pane| pane.tabs().iter().copied())
                .collect::<Vec<_>>(),
            [a, c, b]
        );
        let mut restored = Arrangement::default();
        restored.restore(
            vec![
                (0, vec![a, b], Some(b), f32::NAN),
                (u64::MAX, vec![b, c], Some(b), 9000.0),
            ],
            Some(c),
            vec![81, u64::MAX],
        );
        assert_eq!(restored.selected().collect::<Vec<_>>(), [b, c]);
        assert_eq!(restored.panes()[0].width(), DEFAULT_WIDTH);
        assert_eq!(restored.panes()[1].width(), MAX_WIDTH);
        assert_eq!(
            restored
                .panes()
                .iter()
                .flat_map(|pane| pane.tabs().iter().copied())
                .collect::<Vec<_>>(),
            [a, b, c]
        );
        let new = restored
            .beside(restored.command(), Resource::View(99))
            .unwrap();
        assert_ne!(new.serial(), 81);
        assert_ne!(new.serial(), u64::MAX);
        assert!(!panes.set_width(left, f32::NAN));
        assert!(!panes.set_width(right, f32::INFINITY));
        panes.set_width(left, 9999.0);
        panes.set_width(right, 0.0);
        assert_eq!(
            (
                panes.pane(left).unwrap().width(),
                panes.pane(right).unwrap().width()
            ),
            (MAX_WIDTH, MIN_WIDTH)
        );
    }
}
