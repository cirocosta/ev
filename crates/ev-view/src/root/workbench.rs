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
        let peer_owners = seen.clone();
        for group in &mut self.groups {
            group.companion_width = if group.companion_width.is_finite() {
                group.companion_width.clamp(400., 1200.)
            } else {
                480.
            };
            if !peer_owners.contains(&group.owner) {
                continue;
            }
            let target = match group.mode {
                Auxiliary::Hidden => None,
                Auxiliary::Companion => group.companion.as_ref(),
            };
            if let Some(target) = target
                && (target == &group.owner || !seen.insert(target.clone()))
            {
                group.mode = Auxiliary::Hidden;
                group.swapped = false;
            }
        }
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
                    if !keys.contains(target) {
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
        if self.owner_of(key).is_some() || self.columns.iter().any(|c| c.tabs.contains(key)) {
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
        if self.owner_of(key).is_none()
            && !self.columns.iter().any(|column| column.tabs.contains(key))
            && let Some(source) = self
                .groups
                .iter()
                .find(|group| group.dock.as_ref() == Some(key))
                .map(|group| group.owner.clone())
        {
            self.companion(&source, key);
        }
        let owner = self.owner_of(key).unwrap_or_else(|| key.clone());
        self.ensure(&owner);
        if let Some(column) = self.columns.iter_mut().find(|c| c.tabs.contains(&owner)) {
            column.active = Some(owner);
        }
        self.focused = Some(key.clone());
    }

    pub fn beside(&mut self, key: &Key) {
        self.detach(key);
        self.remove(key);
        self.add_column();
        let column = self.columns.last_mut().unwrap();
        column.tabs.push(key.clone());
        column.active = Some(key.clone());
        self.focused = Some(key.clone());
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
            || self.owner_of(key).is_some_and(|owner| {
                self.columns
                    .iter()
                    .any(|c| c.active.as_ref() == Some(&owner))
            })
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
            });
        }
        self.groups.iter_mut().find(|g| &g.owner == owner).unwrap()
    }

    pub fn owner_of(&self, key: &Key) -> Option<Key> {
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

    pub fn companion(&mut self, source: &Key, target: &Key) {
        if source == target {
            return;
        }
        if self.visible(target) {
            return;
        }
        let focused = self.focused.clone();
        if self.owner_of(source).is_some() {
            self.beside(source);
        }
        self.detach(target);
        self.remove(target);
        let group = self.group(source);
        if !group.companions.contains(target) {
            group.companions.push(target.clone());
        }
        group.companion = Some(target.clone());
        group.mode = Auxiliary::Companion;
        group.swapped = false;
        self.focused = focused;
    }

    pub fn dock(&mut self, source: &Key, target: &Key) {
        if source == target {
            return;
        }
        let focused = self.focused.clone();
        self.detach(target);
        self.remove(target);
        let group = self.group(source);
        if !group.companions.contains(target) {
            group.companions.push(target.clone());
        }
        group.dock = Some(target.clone());
        self.focused = focused;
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
        self.columns[index].active = self.columns[index].tabs.first().cloned();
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
        assert_eq!(bench.columns.len(), 2);
        assert_eq!(bench.owner_of(&key("c")), Some(key("b")));
        assert_eq!(bench.owner_of(&key("b")), None);
        assert_eq!(bench.group(&key("a")).companions, vec![key("b")]);
        bench.focus(&key("c"));
        assert_eq!(bench.adjacent(false), Some(key("a")));
        assert_eq!(bench.local_tabs(), vec![key("b")]);
        bench.close_column();
        assert_eq!(bench.columns.len(), 1);
        assert!(bench.visible(&key("b")) && bench.visible(&key("c")));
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
        assert_eq!(bench.columns.len(), 2);
        assert_eq!(bench.owner_of(&key("fork")), Some(key("b")));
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
        assert_eq!(bench.groups[0].companion, Some(key("b")));
        assert_eq!(bench.references(), vec![key("a")]);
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
        assert_eq!(bench.columns.len(), 1);
        assert!(bench.columns[0].width >= 400.);
        assert!(bench.group(&key("a")).companion_width.is_finite());
        let restored: Workbench =
            serde_json::from_slice(&serde_json::to_vec(&bench).unwrap()).unwrap();
        assert_eq!(restored, bench);
    }
}
