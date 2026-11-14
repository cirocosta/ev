//! Presentation ownership is independent of session provenance.
use super::Key;
use serde::{Deserialize, Serialize};

/// tab identity; a file borrows its owner's services, never its placement.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub(super) enum Surface {
    Session(Key),
    /// a server-owned shell, restored by its exact identity.
    Terminal {
        owner: Key,
        id: String,
    },
    File {
        owner: Key,
    },
    /// what the session changed; saved as `{"changes": key}`, since an
    /// untagged `owner` alone would read back as a file.
    Changes {
        #[serde(rename = "changes")]
        owner: Key,
    },
}

impl Surface {
    pub fn owner(&self) -> &Key {
        match self {
            Self::Session(key)
            | Self::File { owner: key }
            | Self::Terminal { owner: key, .. }
            | Self::Changes { owner: key } => key,
        }
    }
    pub fn session(&self) -> Option<&Key> {
        match self {
            Self::Session(key) => Some(key),
            Self::File { .. } | Self::Terminal { .. } | Self::Changes { .. } => None,
        }
    }
}
impl From<&Key> for Surface {
    fn from(key: &Key) -> Self {
        Self::Session(key.clone())
    }
}
impl From<&Surface> for Surface {
    fn from(surface: &Surface) -> Self {
        surface.clone()
    }
}

/// Which side of a column a split lands on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Side {
    Left,
    Right,
}

/// Which way a tab, column, or history step moves.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Direction {
    Previous,
    Next,
}

impl Direction {
    /// The neighbour of `index`, wrapping around a nonempty list of `count`.
    pub(super) fn wrapped(self, index: usize, count: usize) -> usize {
        match self {
            Self::Previous => (index + count - 1) % count,
            Self::Next => (index + 1) % count,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Column {
    pub id: u64,
    pub tabs: Vec<Surface>,
    pub active: Option<Surface>,
    pub width: f32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct Workbench {
    pub columns: Vec<Column>,
    pub focused: Option<Surface>,
    next_id: u64,
    #[serde(default)]
    pub groups: Vec<Group>,
}

/// A session's context dock: a preview it references without a tab.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Group {
    pub owner: Key,
    #[serde(default)]
    pub dock: Option<Key>,
}

impl Workbench {
    pub fn validate(&mut self) {
        let mut seen = std::collections::HashSet::new();
        let mut ids = std::collections::HashSet::new();
        let mut replacement = 1;
        for column in &mut self.columns {
            if column.id == 0 || column.id > 1_000_000 || !ids.insert(column.id) {
                while ids.contains(&replacement) {
                    replacement += 1;
                }
                column.id = replacement;
                ids.insert(column.id);
            }
            column.width = if column.width.is_finite() {
                column.width.clamp(400., 1600.)
            } else {
                560.
            };
            column.tabs.retain(|key| {
                !key.owner().0.is_empty() && !key.owner().1.is_empty() && seen.insert(key.clone())
            });
            if column
                .active
                .as_ref()
                .is_none_or(|key| !column.tabs.contains(key))
            {
                column.active = column.tabs.first().cloned();
            }
        }
        // a session's Changes tab closes with its conversation tab.
        let sessions: std::collections::HashSet<Key> = self
            .columns
            .iter()
            .flat_map(|c| c.tabs.iter().filter_map(Surface::session).cloned())
            .collect();
        for column in &mut self.columns {
            column.tabs.retain(|surface| match surface {
                Surface::Changes { owner } => sessions.contains(owner),
                _ => true,
            });
            if column
                .active
                .as_ref()
                .is_none_or(|key| !column.tabs.contains(key))
            {
                column.active = column.tabs.first().cloned();
            }
        }
        self.columns.retain(|column| !column.tabs.is_empty());
        self.next_id = self.columns.iter().map(|c| c.id).max().unwrap_or(0);
        let mut owners = std::collections::HashSet::new();
        self.groups
            .retain(|group| owners.insert(group.owner.clone()));
        if let Some(key) = &self.focused
            && let Some(column) = self.columns.iter_mut().find(|c| c.tabs.contains(key))
        {
            column.active = Some(key.clone());
        }
        let seen: std::collections::HashSet<_> = self
            .columns
            .iter()
            .flat_map(|c| c.tabs.iter().cloned())
            .collect();
        if self.focused.as_ref().is_none_or(|key| !seen.contains(key)) {
            self.focused = self.columns.first().and_then(|c| c.active.clone());
        }
    }

    pub fn references(&self) -> Vec<Key> {
        let mut keys: Vec<Key> = self
            .columns
            .iter()
            .flat_map(|c| c.tabs.iter().map(|s| s.owner().clone()))
            .collect();
        let mut seen = std::collections::HashSet::new();
        keys.retain(|key| seen.insert(key.clone()));
        loop {
            let before = keys.len();
            for group in &self.groups {
                if !keys.contains(&group.owner) {
                    continue;
                }
                if let Some(target) = &group.dock
                    && !target.0.is_empty()
                    && !target.1.is_empty()
                    && !keys.contains(target)
                {
                    keys.push(target.clone());
                }
            }
            if keys.len() == before {
                break;
            }
        }
        keys
    }

    pub fn contains(&self, surface: impl Into<Surface>) -> bool {
        let surface = surface.into();
        self.columns
            .iter()
            .any(|column| column.tabs.contains(&surface))
    }

    pub fn ensure(&mut self, key: impl Into<Surface>) {
        let key = &key.into();
        if self.contains(key) {
            return;
        }
        if key.session().is_some()
            && self.columns.iter().any(|c| {
                c.tabs.contains(&Surface::File {
                    owner: key.owner().clone(),
                })
            })
        {
            return;
        }
        // only dock targets need the transitive reference walk; ordinary tabs allocate nothing.
        if self.groups.iter().any(|group| {
            key.session()
                .is_some_and(|key| group.dock.as_ref() == Some(key))
        }) && self.references().contains(key.owner())
        {
            return;
        }
        self.mount(key);
    }

    fn mount(&mut self, key: impl Into<Surface>) {
        let key = &key.into();
        if self.contains(key) {
            return;
        }
        if self.columns.is_empty() {
            self.add_column();
        }
        let index = self
            .focused
            .as_ref()
            .and_then(|focused| {
                let preferred = match (key, focused) {
                    (
                        Surface::Session(_),
                        Surface::File { owner }
                        | Surface::Terminal { owner, .. }
                        | Surface::Changes { owner },
                    ) => Surface::Session(owner.clone()),
                    _ => focused.clone(),
                };
                self.columns
                    .iter()
                    .position(|c| c.tabs.contains(&preferred))
                    .or_else(|| {
                        self.columns
                            .iter()
                            .position(|c| c.tabs.iter().any(|s| s.session().is_some()))
                    })
            })
            .unwrap_or(0);
        self.columns[index].tabs.push(key.clone());
        if self.columns[index].active.is_none() {
            self.columns[index].active = Some(key.clone());
        }
    }

    fn add_column(&mut self) {
        self.insert_column(self.columns.len(), 560.);
    }

    /// A new empty column at `at`, `width` wide; its id is returned.
    fn insert_column(&mut self, at: usize, width: f32) -> u64 {
        self.next_id = self.next_id.wrapping_add(1).max(1);
        while self.columns.iter().any(|column| column.id == self.next_id) {
            self.next_id = self.next_id.wrapping_add(1).max(1);
        }
        let id = self.next_id;
        self.columns.insert(
            at.min(self.columns.len()),
            Column {
                id,
                tabs: Vec::new(),
                active: None,
                width,
            },
        );
        id
    }

    /// Whether a drop beside `target` would change anything: the tab must be
    /// mounted, and the target must hold some other tab, or the split would
    /// only renumber and narrow the column the tab is already alone in.
    pub fn can_split(&self, key: &Surface, target: u64) -> bool {
        self.contains(key)
            && self
                .columns
                .iter()
                .any(|column| column.id == target && column.tabs.iter().any(|tab| tab != key))
    }

    /// Give a surface a column of its own beside `target`, which is what
    /// dropping a tab outside a pane's middle third asks for. The new column
    /// is half the target's width, never narrower than a column may be.
    pub fn split_with(&mut self, key: &Surface, target: u64, side: Side) -> Option<u64> {
        if !self.can_split(key, target) {
            return None;
        }
        let index = self.columns.iter().position(|column| column.id == target)?;
        let width = (self.columns[index].width / 2.).clamp(400., 1600.);
        self.detach(key, None);
        // the column the tab came from may be empty now; the target is not,
        // so it is still there. a detached tab must land somewhere regardless.
        self.columns.retain(|column| !column.tabs.is_empty());
        let at = match self.columns.iter().position(|column| column.id == target) {
            Some(at) if side == Side::Right => at + 1,
            Some(at) => at,
            None => self.columns.len(),
        };
        let id = self.insert_column(at, width);
        let column = &mut self.columns[at];
        column.tabs.push(key.clone());
        column.active = Some(key.clone());
        self.focused = Some(key.clone());
        Some(id)
    }

    pub fn focus(&mut self, key: impl Into<Surface>) {
        let key = &key.into();
        if !self.contains(key) {
            if let Some(source) = self
                .groups
                .iter()
                .find(|group| {
                    key.session()
                        .is_some_and(|key| group.dock.as_ref() == Some(key))
                })
                .map(|group| group.owner.clone())
            {
                self.open_right(&source, key.owner());
            } else {
                self.mount(key);
            }
        }
        if let Some(column) = self.columns.iter_mut().find(|c| c.tabs.contains(key)) {
            column.active = Some(key.clone());
        }
        self.focused = Some(key.clone());
    }

    pub fn beside(&mut self, key: impl Into<Surface>) {
        let key = &key.into();
        self.mount(key);
        let index = self
            .columns
            .iter()
            .position(|c| c.tabs.contains(key))
            .unwrap();
        if index + 1 == self.columns.len() {
            self.add_column();
        }
        let destination = self.columns[index + 1].id;
        self.place_in_column(key, destination);
    }

    pub fn remove(&mut self, key: impl Into<Surface>) {
        let key = &key.into();
        self.detach(key, None);
        self.columns.retain(|c| !c.tabs.is_empty());
        if self.focused.as_ref() == Some(key) {
            self.focused = self.columns.first().and_then(|c| c.active.clone());
        }
    }

    /// takes a tab out of every column but `except`, activating the first
    /// tab left wherever it was active. empty columns stay for the caller.
    fn detach(&mut self, key: &Surface, except: Option<u64>) {
        for column in self.columns.iter_mut().filter(|c| Some(c.id) != except) {
            column.tabs.retain(|tab| tab != key);
            if column.active.as_ref() == Some(key) {
                column.active = column.tabs.first().cloned();
            }
        }
    }

    /// the conversation in focus; a focused file names none.
    pub fn focused_session(&self) -> Option<&Key> {
        self.focused.as_ref().and_then(Surface::session)
    }

    pub fn local_tabs(&self) -> &[Surface] {
        self.focused
            .as_ref()
            .and_then(|key| self.columns.iter().find(|c| c.tabs.contains(key)))
            .map_or(&[], |c| c.tabs.as_slice())
    }

    pub fn visible(&self, key: &Key) -> bool {
        self.columns
            .iter()
            .any(|c| c.active.as_ref().and_then(Surface::session) == Some(key))
    }

    pub fn group(&mut self, owner: &Key) -> &mut Group {
        if !self.groups.iter().any(|g| &g.owner == owner) {
            self.groups.push(Group {
                owner: owner.clone(),
                dock: None,
            });
        }
        self.groups.iter_mut().find(|g| &g.owner == owner).unwrap()
    }

    /// places a tab independently without changing reader focus or the source selection.
    pub fn open_right(&mut self, source: &Key, target: &Key) {
        if source == target {
            return;
        }
        let source = &Surface::from(source);
        let target = &Surface::from(target);
        self.mount(source);
        let Some(index) = self.columns.iter().position(|c| c.tabs.contains(source)) else {
            return;
        };
        if index + 1 == self.columns.len() {
            self.add_column();
        }
        let destination = self.columns[index + 1].id;
        self.detach(target, Some(destination));
        let column = self
            .columns
            .iter_mut()
            .find(|c| c.id == destination)
            .unwrap();
        if !column.tabs.contains(target) {
            column.tabs.push(target.clone());
        }
        // asynchronous creation may add a tab, but must not replace the reader.
        if column.active.is_none() || column.active.as_ref() != self.focused.as_ref() {
            column.active = Some(target.clone());
        }
        self.columns.retain(|column| !column.tabs.is_empty());
    }

    /// A terminal beside its session: a tab in the focused column.
    pub fn open_terminal(&mut self, owner: &Key, id: String) -> Surface {
        let terminal = Surface::Terminal {
            owner: owner.clone(),
            id,
        };
        self.mount(&terminal);
        self.focus(&terminal);
        terminal
    }

    pub fn open_file(&mut self, owner: &Key) {
        self.open_beside_focus(&Surface::File {
            owner: owner.clone(),
        });
    }

    /// A session's Changes: a tab in the focused column, focused; open
    /// already, it only takes the focus.
    pub fn open_changes(&mut self, owner: &Key) -> Surface {
        let changes = Surface::Changes {
            owner: owner.clone(),
        };
        self.open_beside_focus(&changes);
        changes
    }

    fn open_beside_focus(&mut self, file: &Surface) {
        if !self.contains(file) {
            let destination = if let Some(column) = self
                .columns
                .iter()
                .find(|column| column.active.as_ref() == self.focused.as_ref())
            {
                column.id
            } else {
                self.add_column();
                self.columns.last().unwrap().id
            };
            self.place_in_column(file, destination);
        }
        self.focus(file);
    }

    /// persist terminal identities; file tabs and drafts remain transient.
    pub fn session_projection(&self) -> Self {
        let mut saved = self.clone();
        for column in &mut saved.columns {
            column
                .tabs
                .retain(|surface| !matches!(surface, Surface::File { .. }));
        }
        saved.validate();
        saved
    }

    pub fn dock(&mut self, source: &Key, target: &Key) {
        if source == target {
            return;
        }
        self.group(source).dock = Some(target.clone());
    }

    pub fn clear_dock(&mut self, target: &Key) {
        for group in &mut self.groups {
            if group.dock.as_ref() == Some(target) {
                group.dock = None;
            }
        }
    }

    pub fn close_column(&mut self) {
        if self.columns.len() < 2 {
            return;
        }
        let Some(owner) = self.focused.clone() else {
            return;
        };
        let Some(index) = self.columns.iter().position(|c| c.tabs.contains(&owner)) else {
            return;
        };
        let removed = self.columns.remove(index);
        let neighbour = index.min(self.columns.len() - 1);
        self.columns[neighbour].tabs.extend(removed.tabs);
        self.columns[neighbour].active = Some(owner);
    }

    pub fn place_in_column(&mut self, key: impl Into<Surface>, id: u64) {
        let key = &key.into();
        if !self.columns.iter().any(|c| c.id == id) {
            return;
        }
        self.detach(key, None);
        let column = self.columns.iter_mut().find(|c| c.id == id).unwrap();
        column.tabs.push(key.clone());
        column.active = Some(key.clone());
        self.columns.retain(|c| !c.tabs.is_empty());
        self.focused = Some(key.clone());
    }

    pub fn move_to_column(&mut self, direction: Direction) {
        let Some(owner) = self.focused.clone() else {
            return;
        };
        if self.columns.len() < 2 {
            self.beside(&owner);
            return;
        }
        let Some(index) = self.columns.iter().position(|c| c.tabs.contains(&owner)) else {
            return;
        };
        let target = direction.wrapped(index, self.columns.len());
        self.detach(&owner, None);
        self.columns[target].tabs.push(owner.clone());
        self.columns[target].active = Some(owner);
        self.columns.retain(|column| !column.tabs.is_empty());
    }

    pub fn reorder(&mut self, direction: Direction) {
        let Some(owner) = self.focused.clone() else {
            return;
        };
        if let Some(column) = self.columns.iter_mut().find(|c| c.tabs.contains(&owner))
            && let Some(index) = column.tabs.iter().position(|key| key == &owner)
        {
            let target = match direction {
                Direction::Previous => index.saturating_sub(1),
                Direction::Next => (index + 1).min(column.tabs.len() - 1),
            };
            column.tabs.swap(index, target);
        }
    }

    pub fn adjacent(&self, direction: Direction) -> Option<Surface> {
        let focused = self.focused.as_ref()?;
        let index = self
            .columns
            .iter()
            .position(|c| c.active.as_ref() == Some(focused))?;
        self.columns[direction.wrapped(index, self.columns.len())]
            .active
            .clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn key(id: &str) -> Key {
        ("machine".into(), id.into())
    }
    #[test]
    fn moving_preserves_unique_mount_and_local_tabs() {
        let mut bench = Workbench::default();
        bench.focus(&key("a"));
        bench.focus(&key("b"));
        bench.beside(&key("b"));
        assert_eq!(bench.columns.len(), 2);
        assert!(bench.visible(&key("a")) && bench.visible(&key("b")));
        assert_eq!(bench.local_tabs(), vec![Surface::Session(key("b"))]);
        bench.focus(&key("a"));
        assert_eq!(
            bench.adjacent(Direction::Next),
            Some(Surface::Session(key("b")))
        );
        let restored: Workbench =
            serde_json::from_str(&serde_json::to_string(&bench).unwrap()).unwrap();
        assert_eq!(restored.local_tabs(), vec![Surface::Session(key("a"))]);
    }
}

#[cfg(test)]
mod transition_tests {
    use super::*;
    fn key(id: &str) -> Key {
        ("m".into(), id.into())
    }
    #[test]
    fn right_placement_from_a_right_pane_keeps_focus() {
        let mut bench = Workbench::default();
        bench.focus(&key("a"));
        bench.open_right(&key("a"), &key("b"));
        bench.open_right(&key("b"), &key("c"));
        assert_eq!(bench.focused, Some(Surface::Session(key("a"))));
        assert_eq!(bench.columns.len(), 3);
        bench.focus(&key("c"));
        assert_eq!(
            bench.adjacent(Direction::Next),
            Some(Surface::Session(key("a")))
        );
        assert_eq!(bench.local_tabs(), vec![Surface::Session(key("c"))]);
        bench.close_column();
        assert_eq!(bench.columns.len(), 2);
        assert!(!bench.visible(&key("b")) && bench.visible(&key("c")));
    }
    #[test]
    fn dock_survives_restore_without_mounting_or_replacing_right_pane() {
        let mut bench = Workbench::default();
        bench.focus(&key("a"));
        bench.open_right(&key("a"), &key("right"));
        bench.dock(&key("a"), &key("docked"));
        let mut restored: Workbench =
            serde_json::from_slice(&serde_json::to_vec(&bench).unwrap()).unwrap();
        restored.validate();
        restored.ensure(&key("docked"));
        assert_eq!(restored, bench);
        assert_eq!(
            restored.references(),
            vec![key("a"), key("right"), key("docked")]
        );
        assert!(!restored.visible(&key("docked")));
        assert_eq!(restored.focused, Some(Surface::Session(key("a"))));
    }

    #[test]
    fn dock_from_right_pane_keeps_columns_focus_and_fork_routing() {
        let mut bench = Workbench::default();
        bench.focus(&key("a"));
        bench.open_right(&key("a"), &key("b"));
        bench.focus(&key("b"));
        let columns = bench.columns.clone();
        bench.dock(&key("b"), &key("docked"));
        assert_eq!(bench.columns, columns);
        assert_eq!(bench.focused, Some(Surface::Session(key("b"))));
        assert!(bench.references().contains(&key("docked")));
        bench.open_right(&key("b"), &key("fork"));
        assert_eq!(bench.columns.len(), 3);
    }

    #[test]
    fn dock_replacement_and_hide_keep_focus() {
        let mut bench = Workbench::default();
        bench.focus(&key("a"));
        bench.dock(&key("a"), &key("old"));
        bench.dock(&key("a"), &key("new"));
        assert!(!bench.references().contains(&key("old")));
        assert!(bench.references().contains(&key("new")));
        bench.clear_dock(&key("new"));
        assert_eq!(bench.group(&key("a")).dock, None);
        assert_eq!(bench.focused, Some(Surface::Session(key("a"))));
    }

    #[test]
    fn group_without_dock_restores() {
        let mut bench = Workbench::default();
        bench.focus(&key("a"));
        bench.group(&key("a"));
        let mut saved = serde_json::to_value(&bench).unwrap();
        saved["groups"][0].as_object_mut().unwrap().remove("dock");
        let restored: Workbench = serde_json::from_value(saved).unwrap();
        assert_eq!(restored, bench);
    }

    #[test]
    fn restore_rejects_duplicate_mounts_and_repairs_unreadable_dimensions() {
        let mut bench = Workbench::default();
        bench.focus(&key("a"));
        bench.open_right(&key("a"), &key("b"));
        bench.columns[0].width = -1.;
        let mut duplicate = bench.columns[0].clone();
        duplicate.width = f32::NAN;
        bench.columns.push(duplicate);
        bench.validate();
        assert_eq!(bench.columns.len(), 2);
        assert!(bench.columns[0].width >= 400.);
        let restored: Workbench =
            serde_json::from_slice(&serde_json::to_vec(&bench).unwrap()).unwrap();
        assert_eq!(restored, bench);
    }

    fn assert_unique(bench: &Workbench) {
        let mut seen = std::collections::HashSet::new();
        for column in &bench.columns {
            assert_ne!(column.tabs, [] as [Surface; 0]);
            assert!(
                column
                    .active
                    .as_ref()
                    .is_some_and(|k| column.tabs.contains(k))
            );
            for key in &column.tabs {
                assert!(seen.insert(key));
            }
        }
    }

    #[test]
    fn background_placement_never_hides_focused_destination() {
        let mut bench = Workbench::default();
        let (source, reader, created) = (key("source"), key("reader"), key("created"));
        bench.focus(&source);
        bench.open_right(&source, &reader);
        bench.focus(&reader);
        bench.open_right(&source, &created);
        assert_eq!(
            bench.columns[1].active.as_ref(),
            Some(&Surface::Session(reader.clone()))
        );
        assert!(
            bench.columns[1]
                .tabs
                .contains(&Surface::Session(created.clone()))
        );
        assert_eq!(
            bench.focused.as_ref(),
            Some(&Surface::Session(reader.clone()))
        );
        bench.focus(&created);
        assert_eq!(
            bench.columns[1].active.as_ref(),
            Some(&Surface::Session(created.clone()))
        );
    }

    #[test]
    fn drag_placement_preserves_destination_tabs_and_repairs_empty_source() {
        let mut bench = Workbench::default();
        let (left, right, hidden) = (key("left"), key("right"), key("hidden"));
        bench.focus(&left);
        bench.ensure(&hidden);
        bench.open_right(&left, &right);
        let id = bench.columns[1].id;
        bench.place_in_column(&hidden, id);
        assert_eq!(
            bench.columns[0].active.as_ref(),
            Some(&Surface::Session(left.clone()))
        );
        assert_eq!(
            bench.columns[1].tabs,
            [
                Surface::Session(right.clone()),
                Surface::Session(hidden.clone())
            ]
        );
        bench.place_in_column(&left, id);
        assert_eq!(bench.columns.len(), 1);
        assert_eq!(
            bench.columns[0].tabs,
            [
                Surface::Session(right),
                Surface::Session(hidden),
                Surface::Session(left.clone())
            ]
        );
        assert_eq!(
            bench.focused.as_ref(),
            Some(&Surface::Session(left.clone()))
        );
        assert_unique(&bench);
    }

    #[test]
    fn right_pane_survives_source_switch_and_close() {
        let mut bench = Workbench::default();
        bench.focus(&key("a"));
        bench.ensure(&key("other"));
        bench.open_right(&key("a"), &key("right"));
        bench.focus(&key("other"));
        bench.remove(&key("a"));
        assert!(bench.visible(&key("right")));
        assert!(bench.visible(&key("other")));
        assert_eq!(bench.focused, Some(Surface::Session(key("other"))));
        bench.remove(&key("other"));
        assert_eq!(bench.columns.len(), 1);
        assert_eq!(bench.focused, Some(Surface::Session(key("right"))));
        assert_unique(&bench);
    }

    #[test]
    fn right_placement_reuses_adjacent_column_and_preserves_displaced_tabs() {
        let mut bench = Workbench::default();
        bench.focus(&key("a"));
        bench.ensure(&key("same-column"));
        bench.beside(&key("b"));
        bench.ensure(&key("destination-inactive"));
        bench.beside(&key("c"));
        bench.ensure(&key("remaining"));
        bench.focus(&key("a"));
        let source_active = bench.columns[0].active.clone();
        bench.open_right(&key("a"), &key("destination-inactive"));
        assert_eq!(
            bench.columns[1].active,
            Some(Surface::Session(key("destination-inactive")))
        );
        assert!(bench.columns[1].tabs.contains(&Surface::Session(key("b"))));
        bench.open_right(&key("a"), &key("same-column"));
        assert_eq!(bench.columns[0].active, source_active);
        bench.open_right(&key("a"), &key("c"));
        assert_eq!(bench.columns.len(), 3);
        assert_eq!(
            bench.columns[2].active,
            Some(Surface::Session(key("remaining")))
        );
        bench.open_right(&key("a"), &key("remaining"));
        assert_eq!(bench.columns.len(), 2);
        assert_eq!(
            bench.columns[1].active,
            Some(Surface::Session(key("remaining")))
        );
        assert_eq!(bench.focused, Some(Surface::Session(key("a"))));
        bench.open_right(&key("a"), &key("a"));
        assert_unique(&bench);
    }

    #[test]
    fn background_placement_uses_inactive_source_not_focused_column() {
        let mut bench = Workbench::default();
        bench.focus(&key("a"));
        bench.ensure(&key("inactive-source"));
        bench.beside(&key("b"));
        bench.beside(&key("reader"));
        bench.open_right(&key("inactive-source"), &key("new"));
        assert_eq!(bench.columns[0].active, Some(Surface::Session(key("a"))));
        assert_eq!(bench.columns[1].active, Some(Surface::Session(key("new"))));
        assert_eq!(
            bench.columns[2].active,
            Some(Surface::Session(key("reader")))
        );
        assert_eq!(bench.focused, Some(Surface::Session(key("reader"))));
        assert_unique(&bench);
    }

    #[test]
    fn dock_preview_is_transitive_but_opened_tabs_survive_replacement() {
        let mut bench = Workbench::default();
        bench.focus(&key("a"));
        bench.dock(&key("a"), &key("preview"));
        bench.dock(&key("preview"), &key("nested"));
        bench.ensure(&key("nested"));
        assert_eq!(bench.columns[0].tabs, vec![Surface::Session(key("a"))]);
        assert!(bench.references().contains(&key("nested")));
        bench.focus(&key("preview"));
        assert!(bench.visible(&key("preview")));
        bench.dock(&key("a"), &key("replacement"));
        assert!(bench.visible(&key("preview")));
        assert_eq!(bench.focused, Some(Surface::Session(key("preview"))));
        bench.dock(&key("a"), &key("preview"));
        assert!(bench.visible(&key("preview")));
        bench.validate();
        assert_unique(&bench);
        assert!(!bench.visible(&key("nested")));
    }

    #[test]
    fn closing_or_merging_panes_preserves_independent_tabs() {
        let mut bench = Workbench::default();
        bench.focus(&key("a"));
        bench.ensure(&key("left-inactive"));
        bench.open_right(&key("a"), &key("right"));
        bench.focus(&key("right"));
        bench.ensure(&key("right-inactive"));
        bench.open_right(&key("right"), &key("third"));
        bench.remove(&key("a"));
        assert!(bench.visible(&key("right")) && bench.visible(&key("third")));
        bench.close_column();
        assert_eq!(bench.columns.len(), 2);
        for id in ["left-inactive", "right", "right-inactive", "third"] {
            assert!(bench.references().contains(&key(id)));
        }
        assert_eq!(bench.focused, Some(Surface::Session(key("right"))));
        assert!(bench.visible(&key("right")));
        assert_unique(&bench);
    }
}

#[cfg(test)]
mod file_surface_tests {
    use super::*;
    fn key(id: &str) -> Key {
        ("mac".into(), id.into())
    }
    fn file(id: &str) -> Surface {
        Surface::File { owner: key(id) }
    }
    /// Every placement a split can meet, as columns of session ids before and
    /// after; the tab must land once, beside its target, and focused.
    #[test]
    fn split_with_places_the_tab_beside_its_target() {
        fn bench(columns: &[&[&str]]) -> Workbench {
            let mut bench = Workbench::default();
            for (index, tabs) in columns.iter().enumerate() {
                let id = bench.insert_column(index, 560.);
                let column = bench.columns.iter_mut().find(|c| c.id == id).unwrap();
                column.tabs = tabs.iter().map(|tab| Surface::Session(key(tab))).collect();
                column.active = column.tabs.first().cloned();
            }
            bench
        }
        fn shape(bench: &Workbench) -> Vec<Vec<String>> {
            bench
                .columns
                .iter()
                .map(|c| c.tabs.iter().map(|t| t.owner().1.clone()).collect())
                .collect()
        }
        // (name, columns before, tab, target column, side, columns after)
        type Case = (&'static str, Columns, &'static str, u64, Side, Columns);
        type Columns = &'static [&'static [&'static str]];
        let cases: &[Case] = &[
            (
                "own column, right",
                &[&["a", "b"]],
                "b",
                1,
                Side::Right,
                &[&["a"], &["b"]],
            ),
            (
                "own column, left",
                &[&["a", "b"]],
                "b",
                1,
                Side::Left,
                &[&["b"], &["a"]],
            ),
            (
                "from the left",
                &[&["a"], &["b", "c"]],
                "a",
                2,
                Side::Right,
                &[&["b", "c"], &["a"]],
            ),
            (
                "from the right",
                &[&["a", "b"], &["c"]],
                "c",
                1,
                Side::Left,
                &[&["c"], &["a", "b"]],
            ),
            (
                "last column",
                &[&["a"], &["b", "c"]],
                "b",
                2,
                Side::Right,
                &[&["a"], &["c"], &["b"]],
            ),
        ];
        for (name, before, tab, target, side, after) in cases {
            let mut bench = bench(before);
            let tab = Surface::Session(key(tab));
            assert!(bench.split_with(&tab, *target, *side).is_some(), "{name}");
            let expected: Vec<Vec<String>> = after
                .iter()
                .map(|c| c.iter().map(|t| (*t).to_owned()).collect())
                .collect();
            assert_eq!(shape(&bench), expected, "{name}");
            assert_eq!(bench.focused, Some(tab), "{name}");
        }

        // a tab alone in its column has nothing to split from: no change.
        let mut lone = bench(&[&["a"], &["b"]]);
        let before = lone.clone();
        assert_eq!(
            lone.split_with(&Surface::Session(key("a")), 1, Side::Right),
            None
        );
        assert_eq!(lone, before);
        // nor does a tab that is not mounted, or a column that does not exist.
        assert_eq!(
            lone.split_with(&Surface::Session(key("z")), 1, Side::Left),
            None
        );
        assert_eq!(
            lone.split_with(&Surface::Session(key("a")), 9, Side::Left),
            None
        );

        // splitting twice keeps every id unique and every tab mounted once.
        let mut twice = bench(&[&["a", "b", "c"]]);
        twice.split_with(&Surface::Session(key("b")), 1, Side::Right);
        twice.split_with(&Surface::Session(key("c")), 1, Side::Right);
        assert_eq!(shape(&twice), [vec!["a"], vec!["c"], vec!["b"]]);
        let mut ids: Vec<u64> = twice.columns.iter().map(|c| c.id).collect();
        ids.dedup();
        assert_eq!(ids.len(), 3);
        twice.validate();
        assert_eq!(
            shape(&twice),
            [vec!["a"], vec!["c"], vec!["b"]],
            "validate agrees"
        );
    }

    #[test]
    fn file_open_keeps_the_focused_column() {
        let mut bench = Workbench::default();
        bench.focus(&key("owner"));
        bench.open_file(&key("owner"));
        assert_eq!(bench.columns.len(), 1);
        assert_eq!(
            bench.columns[0].tabs,
            [Surface::Session(key("owner")), file("owner")]
        );
        assert_eq!(bench.focused, Some(file("owner")));
    }

    #[test]
    fn accepted_file_selects_right_pane_without_replacing_its_tabs() {
        let mut bench = Workbench::default();
        bench.focus(&key("owner"));
        bench.ensure(&key("other"));
        bench.open_right(&key("owner"), &key("right"));
        bench.focus(&key("right"));
        bench.open_file(&key("owner"));
        assert_eq!(bench.columns.len(), 2);
        assert!(bench.visible(&key("owner")));
        assert_eq!(
            bench.columns[1].tabs,
            [Surface::Session(key("right")), file("owner")]
        );
        assert_eq!(bench.focused, Some(file("owner")));
        bench.focus(&key("other"));
        assert!(
            bench
                .columns
                .iter()
                .any(|c| c.active == Some(file("owner")))
        );
        bench.remove(&key("owner"));
        assert!(bench.references().contains(&key("owner")));
        assert!(
            !bench
                .columns
                .iter()
                .any(|c| c.tabs.contains(&Surface::Session(key("owner"))))
        );
        bench.ensure(&key("owner"));
        assert!(!bench.visible(&key("owner")));
        bench.open_file(&key("owner"));
        assert_eq!(bench.columns.len(), 2);
        assert_eq!(
            bench.references(),
            [key("other"), key("right"), key("owner")]
        );
    }
    #[test]
    fn repeated_file_open_reveals_current_position_and_file_moves_independently() {
        let mut bench = Workbench::default();
        bench.focus(&key("owner"));
        bench.open_file(&key("owner"));
        bench.beside(file("owner"));
        let destination = bench
            .columns
            .iter()
            .find(|c| c.tabs.contains(&file("owner")))
            .unwrap()
            .id;
        bench.focus(&key("owner"));
        bench.open_file(&key("owner"));
        assert_eq!(
            bench
                .columns
                .iter()
                .find(|c| c.tabs.contains(&file("owner")))
                .unwrap()
                .id,
            destination
        );
        assert!(bench.visible(&key("owner")));
        bench.move_to_column(Direction::Previous);
        assert_eq!(bench.columns.len(), 1);
        assert_eq!(bench.columns[0].tabs.len(), 2);
        bench.remove(file("owner"));
        assert!(bench.visible(&key("owner")));
    }
    #[test]
    fn file_only_and_docked_origins_use_focused_column_without_fabricating_a_session() {
        let mut bench = Workbench::default();
        bench.focus(&key("left"));
        bench.dock(&key("left"), &key("docked"));
        bench.open_file(&key("docked"));
        assert_eq!(bench.columns.len(), 1);
        assert_eq!(
            bench.columns[0].tabs,
            [Surface::Session(key("left")), file("docked")]
        );
        bench.remove(&key("left"));
        bench.validate();
        assert_eq!(bench.focused, Some(file("docked")));
        assert_eq!(bench.references(), [key("docked")]);
    }

    #[test]
    fn a_saved_workbench_preserves_exact_terminal_identity() {
        let mut bench = Workbench::default();
        let terminal = bench.open_terminal(&key("a"), "0123456789abcdef0123456789abcdef".into());
        let saved = bench.session_projection();
        let mut restored: Workbench =
            serde_json::from_slice(&serde_json::to_vec(&saved).unwrap()).unwrap();
        restored.validate();
        assert_eq!(restored.focused, Some(terminal.clone()));
        assert!(restored.contains(&terminal));
        assert_eq!(restored, saved);
    }

    #[test]
    fn legacy_record_round_trip_excludes_transient_files_without_mutating_layout() {
        // the record shape predates surface identities. an old reader must still accept new writes.
        #[derive(Deserialize)]
        struct LegacyColumn {
            id: u64,
            tabs: Vec<Key>,
            active: Option<Key>,
            width: f32,
        }
        #[derive(Deserialize)]
        struct Legacy {
            columns: Vec<LegacyColumn>,
            focused: Option<Key>,
            next_id: u64,
            groups: Vec<Group>,
        }
        let record = r#"{"columns":[{"id":1,"tabs":[["mac","a"],["mac","b"]],"active":["mac","a"],"width":560.0}],"focused":["mac","a"],"next_id":1,"groups":[]}"#;
        let mut bench: Workbench = serde_json::from_str(record).unwrap();
        bench.validate();
        bench.open_file(&key("a"));
        bench.remove(&key("a"));
        let live = bench.clone();
        let saved = bench.session_projection();
        assert_eq!(bench, live);
        let old: Legacy = serde_json::from_slice(&serde_json::to_vec(&saved).unwrap()).unwrap();
        assert_eq!(old.columns.len(), 1);
        assert_eq!(old.columns[0].tabs, [key("b")]);
        assert_eq!(old.columns[0].active, Some(key("b")));
        assert_eq!(old.columns[0].id, 1);
        assert_eq!(old.columns[0].width, 560.);
        assert_eq!(old.focused, Some(key("b")));
        assert_eq!(old.next_id, 1);
        assert_eq!(old.groups, [] as [Group; 0]);
        let restored: Workbench =
            serde_json::from_slice(&serde_json::to_vec(&saved).unwrap()).unwrap();
        assert_eq!(restored.references(), [key("b")]);
        assert!(
            restored
                .columns
                .iter()
                .all(|c| c.tabs.iter().all(|s| s.session().is_some()))
        );
    }
}
