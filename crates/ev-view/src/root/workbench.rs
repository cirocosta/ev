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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Auxiliary {
    #[default]
    #[serde(alias = "Children")]
    Hidden,
    Companion,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Group {
    pub owner: Key,
    pub companions: Vec<Key>,
    pub companion: Option<Key>,
    #[serde(default)]
    pub dock: Option<Key>,
    pub mode: Auxiliary,
    pub swapped: bool,
    pub companion_width: f32,
    // membership remains metadata after conversion, never layout authority.
    #[serde(default)]
    independent: bool,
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
        self.migrate_companions();
        let mut owners = std::collections::HashSet::new();
        self.groups
            .retain(|group| owners.insert(group.owner.clone()));
        for group in &mut self.groups {
            group.companion_width = if group.companion_width.is_finite() {
                group.companion_width.clamp(400., 1200.)
            } else {
                480.
            };
            group.mode = Auxiliary::Hidden;
            group.swapped = false;
            group.companion = None;
            group.independent = true;
        }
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

    fn migrate_companions(&mut self) {
        // snapshot legacy visibility before inserting columns or migrating nested owners.
        let mut active: Vec<Key> = self
            .columns
            .iter()
            .filter_map(|c| c.active.clone())
            .collect();
        let mut remaining: Vec<_> = self
            .groups
            .iter()
            .filter(|g| !g.independent)
            .cloned()
            .collect();
        loop {
            let before = remaining.len();
            remaining.retain(|group| {
                if !self.references().contains(&group.owner) {
                    return true;
                }
                let selected = group.companion.as_ref();
                let mut members = group.companions.clone();
                if let Some(key) = selected
                    && !members.contains(key)
                {
                    members.push(key.clone());
                }
                if let Some(key) = group.dock.as_ref()
                    && self.focused.as_ref() == Some(key)
                    && !members.contains(key)
                {
                    members.push(key.clone());
                }
                for key in members {
                    if key.0.is_empty()
                        || key.1.is_empty()
                        || key == group.owner
                        || self.columns.iter().any(|c| c.tabs.contains(&key))
                        || (group.dock.as_ref() == Some(&key)
                            && selected != Some(&key)
                            && self.focused.as_ref() != Some(&key))
                    {
                        continue;
                    }
                    if self.columns.is_empty() {
                        self.add_column();
                    }
                    let owner_column = self
                        .columns
                        .iter()
                        .position(|c| c.tabs.contains(&group.owner))
                        .unwrap_or(0);
                    if group.mode == Auxiliary::Companion
                        && active.contains(&group.owner)
                        && selected == Some(&key)
                    {
                        self.add_column();
                        let mut column = self.columns.pop().unwrap();
                        column.width = if group.companion_width.is_finite() {
                            group.companion_width.clamp(400., 1200.)
                        } else {
                            480.
                        };
                        column.tabs.push(key.clone());
                        active.push(key.clone());
                        column.active = Some(key);
                        self.columns
                            .insert(owner_column + usize::from(!group.swapped), column);
                    } else {
                        self.columns[owner_column].tabs.push(key);
                    }
                }
                false
            });
            if remaining.len() == before {
                break;
            }
        }
        for column in &mut self.columns {
            if column.active.is_none() {
                column.active = column.tabs.first().cloned();
            }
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
                let auxiliary = match group.mode {
                    Auxiliary::Hidden => None,
                    Auxiliary::Companion => group.companion.as_ref(),
                };
                for target in [auxiliary, group.dock.as_ref()].into_iter().flatten() {
                    if !target.0.is_empty() && !target.1.is_empty() && !keys.contains(target) {
                        keys.push(target.clone());
                    }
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
            .and_then(|k| {
                let owner = self.owner_of(k).unwrap_or_else(|| k.clone());
                self.columns.iter().position(|c| c.tabs.contains(&owner))
            })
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
        self.detach(key);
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
            .and_then(|key| {
                let owner = self.owner_of(key).unwrap_or_else(|| key.clone());
                self.columns.iter().find(|c| c.tabs.contains(&owner))
            })
            .map_or(&[], |c| c.tabs.as_slice())
    }

    pub fn visible(&self, key: &Key) -> bool {
        self.columns.iter().any(|c| c.active.as_ref() == Some(key))
    }

    pub fn group(&mut self, owner: &Key) -> &mut Group {
        if !self.groups.iter().any(|g| &g.owner == owner) {
            self.groups.push(Group {
                owner: owner.clone(),
                companions: Vec::new(),
                companion: None,
                dock: None,
                mode: Auxiliary::Hidden,
                swapped: false,
                companion_width: 480.,
                independent: true,
            });
        }
        self.groups.iter_mut().find(|g| &g.owner == owner).unwrap()
    }

    pub fn owner_of(&self, key: &Key) -> Option<Key> {
        if self.columns.iter().any(|column| column.tabs.contains(key)) {
            return None;
        }
        self.groups
            .iter()
            .find(|g| {
                self.columns
                    .iter()
                    .any(|column| column.tabs.contains(&g.owner))
                    && match g.mode {
                        Auxiliary::Companion => g.companion.as_ref() == Some(key),
                        Auxiliary::Hidden => false,
                    }
            })
            .map(|g| g.owner.clone())
    }

    pub fn detach(&mut self, key: &Key) {
        for group in &mut self.groups {
            if group.companion.as_ref() == Some(key) {
                group.mode = Auxiliary::Hidden;
                group.swapped = false;
            }
        }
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
        self.detach(target);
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

    pub fn companion(&mut self, source: &Key, target: &Key) {
        self.open_right(source, target);
    }

    pub fn dock(&mut self, source: &Key, target: &Key) {
        if source == target {
            return;
        }
        let group = self.group(source);
        if !group.companions.contains(target) {
            group.companions.push(target.clone());
        }
        group.dock = Some(target.clone());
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
        let Some(key) = self.focused.clone() else {
            return;
        };
        let owner = self.owner_of(&key).unwrap_or(key);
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
        let Some(key) = self.focused.clone() else {
            return;
        };
        let owner = self.owner_of(&key).unwrap_or(key);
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
        let Some(key) = self.focused.clone() else {
            return;
        };
        let owner = self.owner_of(&key).unwrap_or(key);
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
        let owner = self.owner_of(focused).unwrap_or_else(|| focused.clone());
        let index = self
            .columns
            .iter()
            .position(|c| c.active.as_ref() == Some(&owner))?;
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
    fn auxiliary_creation_from_auxiliary_promotes_without_changing_focus() {
        let mut bench = Workbench::default();
        bench.focus(&key("a"));
        bench.companion(&key("a"), &key("b"));
        bench.group(&key("a")).swapped = true;
        bench.companion(&key("b"), &key("c"));
        assert_eq!(bench.focused, Some(key("a")));
        assert_eq!(bench.columns.len(), 3);
        assert_eq!(bench.owner_of(&key("c")), None);
        assert_eq!(bench.owner_of(&key("b")), None);
        assert_eq!(bench.group(&key("a")).companions, [] as [Key; 0]);
        bench.focus(&key("c"));
        assert_eq!(bench.adjacent(false), Some(key("a")));
        assert_eq!(bench.local_tabs(), vec![key("c")]);
        bench.close_column();
        assert_eq!(bench.columns.len(), 2);
        assert!(!bench.visible(&key("b")) && bench.visible(&key("c")));
    }
    #[test]
    fn dock_survives_restore_without_mounting_or_replacing_companion() {
        let mut bench = Workbench::default();
        bench.focus(&key("a"));
        bench.companion(&key("a"), &key("companion"));
        bench.dock(&key("a"), &key("aside"));
        let mut restored: Workbench =
            serde_json::from_slice(&serde_json::to_vec(&bench).unwrap()).unwrap();
        restored.validate();
        restored.ensure(&key("aside"));
        assert_eq!(restored, bench);
        assert_eq!(
            restored.references(),
            vec![key("a"), key("companion"), key("aside")]
        );
        assert!(!restored.visible(&key("aside")));
        assert_eq!(restored.owner_of(&key("aside")), None);
        assert_eq!(restored.focused, Some(key("a")));
    }

    #[test]
    fn dock_from_auxiliary_keeps_columns_focus_and_fork_routing() {
        let mut bench = Workbench::default();
        bench.focus(&key("a"));
        bench.companion(&key("a"), &key("b"));
        bench.focus(&key("b"));
        let columns = bench.columns.clone();
        bench.dock(&key("b"), &key("aside"));
        assert_eq!(bench.columns, columns);
        assert_eq!(bench.focused, Some(key("b")));
        assert!(bench.references().contains(&key("aside")));
        bench.companion(&key("b"), &key("fork"));
        assert_eq!(bench.columns.len(), 3);
        assert_eq!(bench.owner_of(&key("fork")), None);
    }

    #[test]
    fn dock_replacement_and_hide_preserve_recorded_membership() {
        let mut bench = Workbench::default();
        bench.focus(&key("a"));
        bench.dock(&key("a"), &key("old"));
        bench.dock(&key("a"), &key("new"));
        assert!(!bench.references().contains(&key("old")));
        assert!(bench.references().contains(&key("new")));
        bench.clear_dock(&key("new"));
        assert_eq!(
            bench.group(&key("a")).companions,
            vec![key("old"), key("new")]
        );
        assert_eq!(
            bench.pending_closes,
            [] as [(std::string::String, std::string::String); 0]
        );
        assert_eq!(bench.focused, Some(key("a")));
    }

    #[test]
    fn legacy_group_without_dock_restores() {
        let mut bench = Workbench::default();
        bench.focus(&key("a"));
        bench.group(&key("a"));
        let mut saved = serde_json::to_value(&bench).unwrap();
        saved["groups"][0].as_object_mut().unwrap().remove("dock");
        let restored: Workbench = serde_json::from_value(saved).unwrap();
        assert_eq!(restored, bench);
    }

    #[test]
    fn restore_old_children_mode_as_hidden() {
        let mut bench: Workbench = serde_json::from_value(serde_json::json!({
            "columns": [{
                "id": 1,
                "tabs": [["m", "a"]],
                "active": ["m", "a"],
                "width": 560.0
            }],
            "focused": ["m", "child"],
            "next_id": 1,
            "groups": [{
                "owner": ["m", "a"],
                "companions": [["m", "b"]],
                "companion": ["m", "b"],
                "child": ["m", "child"],
                "mode": "Children",
                "swapped": false,
                "companion_width": 480.0,
                "child_height": 0.45
            }]
        }))
        .unwrap();
        bench.validate();
        assert_eq!(bench.groups[0].mode, Auxiliary::Hidden);
        assert_eq!(bench.groups[0].companions, vec![key("b")]);
        assert_eq!(bench.groups[0].companion, None);
        assert_eq!(bench.references(), vec![key("a"), key("b")]);
        assert_eq!(bench.owner_of(&key("child")), None);
        assert_eq!(bench.focused, Some(key("a")));
        let saved = serde_json::to_value(&bench).unwrap();
        assert_eq!(saved["groups"][0]["mode"], "Hidden");
        assert!(saved["groups"][0].get("child").is_none());
        assert!(saved["groups"][0].get("child_height").is_none());
    }
    #[test]
    fn restore_rejects_duplicate_mounts_and_repairs_unreadable_dimensions() {
        let mut bench = Workbench::default();
        bench.focus(&key("a"));
        bench.companion(&key("a"), &key("b"));
        bench.group(&key("a")).companion_width = f32::NAN;
        bench.columns[0].width = -1.;
        let mut duplicate = bench.columns[0].clone();
        duplicate.width = f32::NAN;
        bench.columns.push(duplicate);
        bench.validate();
        assert_eq!(bench.columns.len(), 2);
        assert!(bench.columns[0].width >= 400.);
        assert!(bench.group(&key("a")).companion_width.is_finite());
        let restored: Workbench =
            serde_json::from_slice(&serde_json::to_vec(&bench).unwrap()).unwrap();
        assert_eq!(restored, bench);
    }

    fn legacy(
        bench: &mut Workbench,
        owner: &str,
        members: &[&str],
        selected: Option<&str>,
        mode: Auxiliary,
        swapped: bool,
    ) {
        let group = bench.group(&key(owner));
        group.independent = false;
        group.companions = members.iter().map(|id| key(id)).collect();
        group.companion = selected.map(key);
        group.mode = mode;
        group.swapped = swapped;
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
        bench.companion(&key("a"), &key("right"));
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
        bench.companion(&key("inactive-source"), &key("new"));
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
    fn migration_preserves_hidden_inactive_nested_members_and_pending_references() {
        let mut bench = Workbench::default();
        bench.focus(&key("inactive"));
        bench.focus(&key("a"));
        // reverse group order requires the migration to revisit newly reachable owners.
        legacy(
            &mut bench,
            "hidden",
            &["nested"],
            Some("nested"),
            Auxiliary::Hidden,
            false,
        );
        legacy(
            &mut bench,
            "inactive",
            &["i-hidden", "i-selected"],
            Some("i-selected"),
            Auxiliary::Companion,
            true,
        );
        legacy(
            &mut bench,
            "a",
            &["hidden", "visible", "dock"],
            Some("visible"),
            Auxiliary::Companion,
            false,
        );
        bench.group(&key("a")).dock = Some(key("dock"));
        bench.pending_closes.push(key("pending"));
        bench.validate();
        assert_eq!(bench.columns.len(), 2);
        assert_eq!(bench.columns[0].active, Some(key("a")));
        assert_eq!(bench.columns[1].active, Some(key("visible")));
        for id in ["hidden", "nested", "i-hidden", "i-selected"] {
            assert!(bench.columns[0].tabs.contains(&key(id)));
        }
        assert!(!bench.columns.iter().any(|c| c.tabs.contains(&key("dock"))));
        assert!(bench.references().contains(&key("pending")));
        assert!(bench.references().contains(&key("dock")));
        assert!(bench.groups.iter().all(|g| g.independent
            && g.mode == Auxiliary::Hidden
            && !g.swapped
            && g.companion.is_none()));
        let once = bench.clone();
        bench.validate();
        assert_eq!(bench, once);
        // closing a converted member must not resurrect it from old membership.
        bench.remove(&key("hidden"));
        bench.validate();
        assert!(!bench.references().contains(&key("hidden")));
        assert_unique(&bench);
    }

    #[test]
    fn migration_swaps_visible_order_and_preserves_focused_selected_dock() {
        for swapped in [false, true] {
            let mut bench = Workbench::default();
            bench.focus(&key("a"));
            legacy(
                &mut bench,
                "a",
                &["dock", "hidden"],
                Some("dock"),
                Auxiliary::Companion,
                swapped,
            );
            bench.group(&key("a")).dock = Some(key("dock"));
            bench.focused = Some(key("dock"));
            bench.validate();
            assert_eq!(
                bench.columns[usize::from(!swapped)].active,
                Some(key("dock"))
            );
            assert_eq!(bench.focused, Some(key("dock")));
            assert_eq!(bench.owner_of(&key("dock")), None);
            assert_unique(&bench);
        }
    }

    #[test]
    fn migration_existing_independent_placement_wins_over_legacy_layout() {
        let mut bench = Workbench::default();
        bench.focus(&key("a"));
        bench.beside(&key("target"));
        bench.ensure(&key("other"));
        bench.focus(&key("other"));
        legacy(
            &mut bench,
            "a",
            &["target", "hidden"],
            Some("target"),
            Auxiliary::Companion,
            true,
        );
        let destination = bench.columns[1].clone();
        bench.validate();
        assert_eq!(bench.columns.len(), 2);
        assert_eq!(bench.columns[1], destination);
        assert_eq!(bench.focused, Some(key("other")));
        assert!(bench.columns[0].tabs.contains(&key("hidden")));
        assert_unique(&bench);
    }

    #[test]
    fn migration_ignores_invalid_keys_self_members_and_duplicate_mounts() {
        let mut bench = Workbench::default();
        bench.focus(&key("a"));
        legacy(
            &mut bench,
            "a",
            &["a", "b", "b", ""],
            Some("b"),
            Auxiliary::Companion,
            false,
        );
        bench.columns[0].id = 0;
        bench.columns[0]
            .tabs
            .push((String::new(), "invalid".into()));
        bench.columns[0].active = Some(key("absent"));
        bench.columns[0].width = f32::INFINITY;
        bench.group(&key("a")).companion_width = f32::NAN;
        bench.validate();
        assert_eq!(bench.references(), vec![key("a"), key("b")]);
        assert!(
            bench
                .columns
                .iter()
                .all(|c| c.id > 0 && c.width.is_finite())
        );
        assert_unique(&bench);
        let once = bench.clone();
        bench.validate();
        assert_eq!(bench, once);
    }

    #[test]
    fn migration_selected_dock_is_a_tab_even_when_owner_or_companion_is_hidden() {
        for owner_active in [false, true] {
            for mode in [Auxiliary::Hidden, Auxiliary::Companion] {
                let mut bench = Workbench::default();
                bench.focus(&key("a"));
                if !owner_active {
                    bench.focus(&key("other"));
                }
                legacy(&mut bench, "a", &["dock"], Some("dock"), mode, false);
                bench.group(&key("a")).dock = Some(key("dock"));
                bench.validate();
                assert!(bench.columns.iter().any(|c| c.tabs.contains(&key("dock"))));
                assert_eq!(
                    bench.columns.len(),
                    if owner_active && mode == Auxiliary::Companion {
                        2
                    } else {
                        1
                    }
                );
                assert_eq!(
                    bench.focused,
                    Some(key(if owner_active { "a" } else { "other" }))
                );
                let mut restored: Workbench =
                    serde_json::from_value(serde_json::to_value(&bench).unwrap()).unwrap();
                restored.validate();
                assert_eq!(restored, bench);
            }
        }
    }

    #[test]
    fn migration_preserves_members_owned_by_transitive_dock_without_mounting_dock() {
        let mut bench = Workbench::default();
        bench.focus(&key("a"));
        legacy(
            &mut bench,
            "preview",
            &["hidden"],
            None,
            Auxiliary::Hidden,
            false,
        );
        legacy(
            &mut bench,
            "a",
            &["preview"],
            None,
            Auxiliary::Hidden,
            false,
        );
        bench.group(&key("a")).dock = Some(key("preview"));
        bench.group(&key("preview")).dock = Some(key("nested-preview"));
        bench.validate();
        assert_eq!(bench.columns[0].tabs, vec![key("a"), key("hidden")]);
        assert!(bench.references().contains(&key("nested-preview")));
        bench.ensure(&key("preview"));
        bench.ensure(&key("nested-preview"));
        assert_eq!(bench.columns.len(), 1);
        assert_eq!(bench.columns[0].tabs, vec![key("a"), key("hidden")]);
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
    fn migration_of_pending_owner_without_columns_is_safe_and_keeps_transitive_refs() {
        let mut bench = Workbench::default();
        bench.pending_closes.push(key("a"));
        legacy(&mut bench, "a", &["hidden"], None, Auxiliary::Hidden, false);
        bench.group(&key("a")).dock = Some(key("preview"));
        bench.group(&key("preview")).dock = Some(key("nested"));
        bench.validate();
        assert!(bench.references().contains(&key("a")));
        assert!(bench.references().contains(&key("hidden")));
        assert!(bench.references().contains(&key("preview")));
        assert!(bench.references().contains(&key("nested")));
        assert_unique(&bench);
    }
}
