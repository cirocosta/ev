//! Presentation ownership is independent of session provenance.
use super::Key;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Column {
    pub id: u64,
    pub tabs: Vec<Key>,
    pub active: Option<Key>,
    pub width: f32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct Workbench {
    pub columns: Vec<Column>,
    pub focused: Option<Key>,
    next_id: u64,
    #[serde(default)]
    pub groups: Vec<Group>,
    #[serde(default)]
    pub pending_closes: Vec<Key>,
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
            column
                .tabs
                .retain(|key| !key.0.is_empty() && !key.1.is_empty() && seen.insert(key.clone()));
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
        let seen: std::collections::HashSet<_> = self.references().into_iter().collect();
        if self.focused.as_ref().is_none_or(|key| !seen.contains(key)) {
            self.focused = self.columns.first().and_then(|c| c.active.clone());
        }
    }

    pub fn references(&self) -> Vec<Key> {
        let mut keys: Vec<Key> = self
            .columns
            .iter()
            .flat_map(|c| c.tabs.iter().cloned())
            .collect();
        for key in &self.pending_closes {
            if !keys.contains(key) {
                keys.push(key.clone());
            }
        }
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

    pub fn ensure(&mut self, key: &Key) {
        if self.columns.iter().any(|c| c.tabs.contains(key)) {
            return;
        }
        // only dock targets need the transitive reference walk; ordinary tabs allocate nothing.
        if self
            .groups
            .iter()
            .any(|group| group.dock.as_ref() == Some(key))
            && self.references().contains(key)
        {
            return;
        }
        self.mount(key);
    }

    fn mount(&mut self, key: &Key) {
        if self.columns.iter().any(|c| c.tabs.contains(key)) {
            return;
        }
        if self.columns.is_empty() {
            self.add_column();
        }
        let index = self
            .focused
            .as_ref()
            .and_then(|k| self.columns.iter().position(|c| c.tabs.contains(k)))
            .unwrap_or(0);
        self.columns[index].tabs.push(key.clone());
        if self.columns[index].active.is_none() {
            self.columns[index].active = Some(key.clone());
        }
    }

    fn add_column(&mut self) {
        self.next_id = self.next_id.wrapping_add(1).max(1);
        while self.columns.iter().any(|column| column.id == self.next_id) {
            self.next_id = self.next_id.wrapping_add(1).max(1);
        }
        self.columns.push(Column {
            id: self.next_id,
            tabs: Vec::new(),
            active: None,
            width: 560.,
        });
    }

    pub fn focus(&mut self, key: &Key) {
        if !self.columns.iter().any(|column| column.tabs.contains(key)) {
            if let Some(source) = self
                .groups
                .iter()
                .find(|group| group.dock.as_ref() == Some(key))
                .map(|group| group.owner.clone())
            {
                self.open_right(&source, key);
            } else {
                self.ensure(key);
            }
        }
        if let Some(column) = self.columns.iter_mut().find(|c| c.tabs.contains(key)) {
            column.active = Some(key.clone());
        }
        self.focused = Some(key.clone());
    }

    pub fn beside(&mut self, key: &Key) {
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

    pub fn remove(&mut self, key: &Key) {
        for column in &mut self.columns {
            column.tabs.retain(|k| k != key);
            if column.active.as_ref() == Some(key) {
                column.active = column.tabs.first().cloned();
            }
        }
        self.columns.retain(|c| !c.tabs.is_empty());
        if self.focused.as_ref() == Some(key) {
            self.focused = self.columns.first().and_then(|c| c.active.clone());
        }
    }

    pub fn local_tabs(&self) -> &[Key] {
        self.focused
            .as_ref()
            .and_then(|key| self.columns.iter().find(|c| c.tabs.contains(key)))
            .map_or(&[], |c| c.tabs.as_slice())
    }

    pub fn visible(&self, key: &Key) -> bool {
        self.columns.iter().any(|c| c.active.as_ref() == Some(key))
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
        self.mount(source);
        let Some(index) = self.columns.iter().position(|c| c.tabs.contains(source)) else {
            return;
        };
        if index + 1 == self.columns.len() {
            self.add_column();
        }
        let destination = self.columns[index + 1].id;
        for column in &mut self.columns {
            if column.id != destination {
                column.tabs.retain(|key| key != target);
                if column.active.as_ref() == Some(target) {
                    column.active = column.tabs.first().cloned();
                }
            }
        }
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

    pub fn place_in_column(&mut self, key: &Key, id: u64) {
        if !self.columns.iter().any(|c| c.id == id) {
            return;
        }
        for column in &mut self.columns {
            column.tabs.retain(|tab| tab != key);
            if column.active.as_ref() == Some(key) {
                column.active = column.tabs.first().cloned();
            }
        }
        let column = self.columns.iter_mut().find(|c| c.id == id).unwrap();
        column.tabs.push(key.clone());
        column.active = Some(key.clone());
        self.columns.retain(|c| !c.tabs.is_empty());
        self.focused = Some(key.clone());
    }

    pub fn move_to_column(&mut self, backwards: bool) {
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
        let count = self.columns.len();
        let target = (index + if backwards { count - 1 } else { 1 }) % count;
        self.columns[index].tabs.retain(|key| key != &owner);
        if self.columns[index].active.as_ref() == Some(&owner) {
            self.columns[index].active = self.columns[index].tabs.first().cloned();
        }
        self.columns[target].tabs.push(owner.clone());
        self.columns[target].active = Some(owner);
        self.columns.retain(|column| !column.tabs.is_empty());
    }

    pub fn reorder(&mut self, backwards: bool) {
        let Some(owner) = self.focused.clone() else {
            return;
        };
        if let Some(column) = self.columns.iter_mut().find(|c| c.tabs.contains(&owner))
            && let Some(index) = column.tabs.iter().position(|key| key == &owner)
        {
            let target = if backwards {
                index.saturating_sub(1)
            } else {
                (index + 1).min(column.tabs.len() - 1)
            };
            column.tabs.swap(index, target);
        }
    }

    pub fn adjacent(&self, backwards: bool) -> Option<Key> {
        let focused = self.focused.as_ref()?;
        let index = self
            .columns
            .iter()
            .position(|c| c.active.as_ref() == Some(focused))?;
        let count = self.columns.len();
        self.columns[(index + if backwards { count - 1 } else { 1 }) % count]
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
        assert_eq!(bench.local_tabs(), vec![key("b")]);
        bench.focus(&key("a"));
        assert_eq!(bench.adjacent(false), Some(key("b")));
        let restored: Workbench =
            serde_json::from_str(&serde_json::to_string(&bench).unwrap()).unwrap();
        assert_eq!(restored.local_tabs(), vec![key("a")]);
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
        assert_eq!(bench.focused, Some(key("a")));
        assert_eq!(bench.columns.len(), 3);
        bench.focus(&key("c"));
        assert_eq!(bench.adjacent(false), Some(key("a")));
        assert_eq!(bench.local_tabs(), vec![key("c")]);
        bench.close_column();
        assert_eq!(bench.columns.len(), 2);
        assert!(!bench.visible(&key("b")) && bench.visible(&key("c")));
    }
    #[test]
    fn dock_survives_restore_without_mounting_or_replacing_right_pane() {
        let mut bench = Workbench::default();
        bench.focus(&key("a"));
        bench.open_right(&key("a"), &key("right"));
        bench.dock(&key("a"), &key("aside"));
        let mut restored: Workbench =
            serde_json::from_slice(&serde_json::to_vec(&bench).unwrap()).unwrap();
        restored.validate();
        restored.ensure(&key("aside"));
        assert_eq!(restored, bench);
        assert_eq!(
            restored.references(),
            vec![key("a"), key("right"), key("aside")]
        );
        assert!(!restored.visible(&key("aside")));
        assert_eq!(restored.focused, Some(key("a")));
    }

    #[test]
    fn dock_from_right_pane_keeps_columns_focus_and_fork_routing() {
        let mut bench = Workbench::default();
        bench.focus(&key("a"));
        bench.open_right(&key("a"), &key("b"));
        bench.focus(&key("b"));
        let columns = bench.columns.clone();
        bench.dock(&key("b"), &key("aside"));
        assert_eq!(bench.columns, columns);
        assert_eq!(bench.focused, Some(key("b")));
        assert!(bench.references().contains(&key("aside")));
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
        assert_eq!(
            bench.pending_closes,
            [] as [(std::string::String, std::string::String); 0]
        );
        assert_eq!(bench.focused, Some(key("a")));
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
            assert_ne!(column.tabs, [] as [Key; 0]);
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
        assert_eq!(bench.columns[1].active.as_ref(), Some(&reader));
        assert!(bench.columns[1].tabs.contains(&created));
        assert_eq!(bench.focused.as_ref(), Some(&reader));
        bench.focus(&created);
        assert_eq!(bench.columns[1].active.as_ref(), Some(&created));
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
        assert_eq!(bench.columns[0].active.as_ref(), Some(&left));
        assert_eq!(bench.columns[1].tabs, [right.clone(), hidden.clone()]);
        bench.place_in_column(&left, id);
        assert_eq!(bench.columns.len(), 1);
        assert_eq!(bench.columns[0].tabs, [right, hidden, left.clone()]);
        assert_eq!(bench.focused.as_ref(), Some(&left));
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
        assert_eq!(bench.focused, Some(key("other")));
        bench.remove(&key("other"));
        assert_eq!(bench.columns.len(), 1);
        assert_eq!(bench.focused, Some(key("right")));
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
        assert_eq!(bench.columns[1].active, Some(key("destination-inactive")));
        assert!(bench.columns[1].tabs.contains(&key("b")));
        bench.open_right(&key("a"), &key("same-column"));
        assert_eq!(bench.columns[0].active, source_active);
        bench.open_right(&key("a"), &key("c"));
        assert_eq!(bench.columns.len(), 3);
        assert_eq!(bench.columns[2].active, Some(key("remaining")));
        bench.open_right(&key("a"), &key("remaining"));
        assert_eq!(bench.columns.len(), 2);
        assert_eq!(bench.columns[1].active, Some(key("remaining")));
        assert_eq!(bench.focused, Some(key("a")));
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
        assert_eq!(bench.columns[0].active, Some(key("a")));
        assert_eq!(bench.columns[1].active, Some(key("new")));
        assert_eq!(bench.columns[2].active, Some(key("reader")));
        assert_eq!(bench.focused, Some(key("reader")));
        assert_unique(&bench);
    }

    #[test]
    fn dock_preview_is_transitive_but_opened_tabs_survive_replacement() {
        let mut bench = Workbench::default();
        bench.focus(&key("a"));
        bench.dock(&key("a"), &key("preview"));
        bench.dock(&key("preview"), &key("nested"));
        bench.ensure(&key("nested"));
        assert_eq!(bench.columns[0].tabs, vec![key("a")]);
        assert!(bench.references().contains(&key("nested")));
        bench.focus(&key("preview"));
        assert!(bench.visible(&key("preview")));
        bench.dock(&key("a"), &key("replacement"));
        assert!(bench.visible(&key("preview")));
        assert_eq!(bench.focused, Some(key("preview")));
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
        assert_eq!(bench.focused, Some(key("right")));
        assert!(bench.visible(&key("right")));
        assert_unique(&bench);
    }

    #[test]
    fn pending_owner_without_columns_keeps_transitive_dock_references() {
        let mut bench = Workbench::default();
        bench.pending_closes.push(key("a"));
        bench.group(&key("a")).dock = Some(key("preview"));
        bench.group(&key("preview")).dock = Some(key("nested"));
        bench.validate();
        assert_eq!(
            bench.references(),
            vec![key("a"), key("preview"), key("nested")]
        );
        assert_unique(&bench);
    }
}
