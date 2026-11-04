//! A single session feed, with explicit filters and interaction-held identities.

use std::collections::BTreeMap;

use rustc_hash::FxHashSet;

use ev_gui::{Context, KeyDownEvent, ListOffset, Window, px};

use super::Root;
use super::empty::Facts;
use super::listing::{self, Entry, archived};
use super::session_filters::Event;
use super::sidebar::{Side, SideRow, locate};
use crate::crumbs::Reveal;

impl Root {
    pub(super) fn activate_session_row(&mut self, key: super::Key, cx: &mut Context<Self>) {
        let Some(record) = self.machines.as_ref().ok().and_then(|machines| {
            let machine = machines.iter().find(|m| m.server.machine == key.0)?;
            let session = machine
                .sessions
                .as_ref()
                .ok()?
                .iter()
                .find(|s| s.id == key.1)?;
            Some(archived(session) || session.review.is_some())
        }) else {
            return;
        };
        self.sidebar_cursor = Some(key.clone());
        self.hide_card(cx);
        if record {
            self.show_archive(Some(key), cx);
        } else if let Some(client) = self.client(&key.0) {
            self.navigate_session(key.0, key.1, &client, cx);
            self.focus_composer(cx);
        }
    }

    pub(super) fn session_filter_event(&mut self, event: &Event, cx: &mut Context<Self>) {
        match event {
            Event::Query(query) => self.activity.get_mut().query.clone_from(query),
            Event::Machine(machine) => self.activity.get_mut().machine.clone_from(machine),
            Event::Project(project) => self.activity.get_mut().project.clone_from(project),
            Event::New => {
                let filters = self.activity.borrow();
                let (project, machine) = (filters.project.clone(), filters.machine.clone());
                drop(filters);
                self.draft_for_project(
                    project.as_deref().unwrap_or(listing::GENERAL_KEY),
                    machine.as_deref(),
                    cx,
                );
                return;
            }
            Event::Directory => {
                self.show_directory(cx);
                return;
            }
            Event::Projects => {
                self.show_work_projects(cx);
                return;
            }
            Event::Settings => {
                self.request_settings(cx);
                return;
            }
            Event::Connect => {
                self.connection_wanted = Some(false);
                cx.notify();
                return;
            }
            Event::Archive => {
                self.show_archive(None, cx);
                return;
            }
            Event::ArchiveProject(id) => {
                self.begin_project_archive(id.clone(), cx);
                return;
            }
            Event::ShowMachine(machine) => {
                self.show_machine(machine, cx);
                return;
            }
        }
        self.side_anchor = None;
        self.side_built = None;
        self.sidebar_cursor = None;
        self.sidebar_list.scroll_to(ListOffset {
            item_ix: 0,
            offset_in_item: px(0.),
        });
        cx.notify();
    }

    pub(super) fn sync_session_filters(&mut self, cx: &mut Context<Self>) {
        let mut projects = BTreeMap::new();
        let mut associations = FxHashSet::default();
        let mut machines = Vec::new();
        if let Ok(listing) = &self.machines {
            for machine in listing {
                let name = machine.server.machine.clone();
                let label = if machine.stale.is_some() || machine.sessions.is_err() {
                    format!("{name} · offline")
                } else {
                    name.clone()
                };
                machines.push((name, label));
                for project in machine
                    .work_projects
                    .iter()
                    .flatten()
                    .filter(|p| !p.archived)
                {
                    projects.insert(
                        format!("{}{}", listing::PROJECT_PREFIX, project.id),
                        project.name.clone(),
                    );
                }
                for session in machine.sessions.as_deref().into_iter().flatten() {
                    let association = session.project_id.as_deref().filter(|id| !id.is_empty());
                    if associations.insert(association) {
                        let key = listing::project_key(session).into_owned();
                        let label = self.project_label(&key);
                        projects.entry(key).or_insert(label);
                    }
                }
            }
        }
        projects
            .entry(listing::GENERAL_KEY.into())
            .or_insert_with(|| "Unassigned".into());
        machines.sort_by(|a, b| a.0.cmp(&b.0));
        let mut projects: Vec<_> = projects.into_iter().collect();
        projects.sort_by_cached_key(|(key, label)| (label.to_lowercase(), key.clone()));
        let filters = self.activity.borrow();
        self.session_filters.update(cx, |controls, cx| {
            controls.set_choices(machines, projects, cx);
            controls.set_filters(
                &filters.query,
                filters.machine.clone(),
                filters.project.clone(),
                cx,
            );
        });
    }

    /// One session feed; provenance shapes branches, not duplicate sections.
    pub(super) fn session_list_rows(
        &self,
        place: Option<&Reveal>,
    ) -> (Vec<SideRow>, Option<usize>) {
        let mut rows: Vec<_> = self
            .setups
            .iter()
            .map(|s| {
                SideRow::new(
                    0.,
                    Side::Setup {
                        id: s.id.clone(),
                        title: s.title.clone(),
                        state: s.state,
                    },
                )
            })
            .collect();
        let machines = match &self.machines {
            Ok(machines) => machines,
            Err(why) => {
                rows.push(SideRow::new(0., Side::Message(why.clone(), true)));
                return (rows, None);
            }
        };
        let (recent, all) = self
            .listed_at
            .borrow_mut()
            .orders
            .both(self.listing_changes, machines);
        *self.facts.borrow_mut() = Some((
            self.side_inputs(),
            Facts {
                waiting: self.needing(&recent),
                start: self.start_of(&recent),
            },
        ));
        let mut labels = BTreeMap::new();
        if !self.activity.borrow().query.trim().is_empty() {
            for (_, session) in &all {
                let association = session.project_id.as_deref().filter(|id| !id.is_empty());
                labels
                    .entry(association)
                    .or_insert_with(|| self.project_label(&listing::project_key(session)));
            }
        }
        let mut activity = self.activity.borrow_mut();
        let mut unique = FxHashSet::default();
        let ordered: Vec<Entry> = activity
            .ordered(&all, Some(&self.seen))
            .into_iter()
            .filter(|entry| unique.insert((entry.0, entry.1.id.as_str())))
            .collect();
        let ownership = ownership_entries(&all, &ordered);
        let full =
            self.forests
                .borrow_mut()
                .forest(None, &ownership, &self.seen, self.listing_changes);
        let filtering = activity.filtering();
        let filtered: Vec<Entry> = ordered
            .iter()
            .copied()
            .filter(|&entry| {
                let gone = full
                    .as_ref()
                    .and_then(|f| f.find(entry).map(|i| f.gone(i)))
                    .unwrap_or_else(|| archived(entry.1));
                let association = entry.1.project_id.as_deref().filter(|id| !id.is_empty());
                !gone
                    && activity.matches(entry, labels.get(&association).map_or("", String::as_str))
            })
            .collect();
        drop(activity);
        let mut forest = self.forests.borrow_mut().forest(
            Some("\0feed-filtered"),
            &filtered,
            &self.seen,
            self.listing_changes,
        );
        if let Some(forest) = &mut forest {
            if filtering {
                let open = filtered
                    .iter()
                    .map(|(machine, session)| (machine.to_string(), session.id.clone()))
                    .collect();
                forest.unfold(&open);
            } else {
                forest.unfold(&self.unfolded);
            }
        }
        self.append_session_roots(&filtered, forest.as_ref(), machines, filtering, &mut rows);
        self.session_list_messages(machines, &mut rows);
        let found = match place {
            Some(Reveal::Project(key)) => rows.iter().position(|row| match row.side {
                Side::Session { at: (mi, si), .. } => machines[mi]
                    .sessions
                    .as_ref()
                    .is_ok_and(|s| listing::project_key(&s[si]) == key.as_str()),
                _ => false,
            }),
            Some(Reveal::Cluster) => Some(0),
            None => None,
        };
        (rows, found)
    }

    fn append_session_roots<'a>(
        &self,
        filtered: &[Entry<'a>],
        forest: Option<&super::ancestry::Forest<'a>>,
        machines: &[crate::feed::MachineSessions],
        filtering: bool,
        rows: &mut Vec<SideRow>,
    ) {
        // The earliest member promotes its whole branch, including active children.
        let mut roots = Vec::new();
        let mut included = FxHashSet::default();
        for &entry in filtered {
            let (root, gone) = forest
                .and_then(|f| Some(f.top(f.find(entry)?)))
                .unwrap_or((entry, archived(entry.1)));
            if !gone && !archived(root.1) && included.insert((root.0, root.1.id.as_str())) {
                roots.push(root);
            }
        }
        let at = locate(machines);
        for root in roots {
            let start = rows.len();
            Self::session_tree(root, forest, 0., &at, rows);
            if !filtering {
                self.limit_children(root, machines, start, rows);
            }
        }
    }

    fn session_list_messages(
        &self,
        machines: &[crate::feed::MachineSessions],
        rows: &mut Vec<SideRow>,
    ) {
        for machine in machines {
            if let Err(why) = &machine.sessions
                && self
                    .activity
                    .borrow()
                    .machine
                    .as_deref()
                    .is_none_or(|m| m == machine.server.machine)
            {
                rows.push(SideRow::new(
                    0.,
                    Side::Message(format!("{}: {why}", machine.server.machine), true),
                ));
            }
        }
        if rows.is_empty() {
            let filters = self.activity.borrow();
            let message = if machines.is_empty() {
                "Looking for ev servers"
            } else if filters.query.is_empty()
                && filters.machine.is_none()
                && filters.project.is_none()
            {
                "No sessions yet"
            } else {
                "No matching sessions"
            };
            rows.push(SideRow::new(0., Side::Message(message.into(), false)));
        }
    }

    pub(super) fn hold_session_order(&mut self, pointed: bool, cx: &mut Context<Self>) {
        self.sidebar_pointer = pointed;
        self.update_session_hold(cx);
    }

    fn update_session_hold(&mut self, cx: &mut Context<Self>) {
        let held = self.sidebar_pointer || self.sidebar_keyboard;
        if self.activity.borrow().held == held {
            return;
        }
        if self.side_anchor.is_none() {
            self.side_anchor = self.top_conversation();
        }
        self.activity.get_mut().held = held;
        self.side_built = None;
        cx.notify();
    }

    pub(super) fn sync_session_focus(&mut self, window: &Window, cx: &mut Context<Self>) {
        let focused = self.sidebar_focus.contains_focused(window, cx);
        if self.sidebar_keyboard != focused {
            self.sidebar_keyboard = focused;
            self.update_session_hold(cx);
        }
    }

    pub(super) fn session_list_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.key == "tab" {
            if event.keystroke.modifiers.shift {
                window.focus_prev();
            } else {
                window.focus_next();
            }
            cx.stop_propagation();
            return;
        }
        if !self.sidebar_focus.is_focused(window) {
            return;
        }
        let keys: Vec<_> = self
            .side
            .iter()
            .enumerate()
            .filter_map(|(ix, row)| {
                let Side::Session { at: (mi, si), .. } = row.side else {
                    return None;
                };
                let machine = self.machines.as_ref().ok()?.get(mi)?;
                let session = machine.sessions.as_ref().ok()?.get(si)?;
                Some((ix, (machine.server.machine.clone(), session.id.clone())))
            })
            .collect();
        match event.keystroke.key.as_str() {
            "up" | "down" if !keys.is_empty() => {
                let current = self.sidebar_cursor.as_ref().or(self.selected.as_ref());
                let at = keys.iter().position(|(_, key)| Some(key) == current);
                let next = if event.keystroke.key == "up" {
                    at.unwrap_or(1).saturating_sub(1)
                } else {
                    at.map_or(0, |at| (at + 1).min(keys.len() - 1))
                };
                self.sidebar_cursor = Some(keys[next].1.clone());
                self.sidebar_list.scroll_to_reveal_item(keys[next].0);
            }
            "enter" => {
                if let Some(key) = self
                    .sidebar_cursor
                    .as_ref()
                    .or(self.selected.as_ref())
                    .filter(|key| keys.iter().any(|(_, visible)| visible == *key))
                    .cloned()
                {
                    self.activate_session_row(key, cx);
                }
            }
            "escape" => {
                window.focus(&self.focus);
                self.sidebar_cursor = None;
            }
            _ => return,
        }
        cx.stop_propagation();
        window.prevent_default();
        cx.notify();
    }
}

// ownership ignores activity order but must use the same canonical records.
fn ownership_entries<'a>(all: &[Entry<'a>], canonical: &[Entry<'a>]) -> Vec<Entry<'a>> {
    let mut chosen: FxHashSet<_> = canonical
        .iter()
        .map(|&(machine, session)| (machine, std::ptr::from_ref(session)))
        .collect();
    all.iter()
        .copied()
        .filter(|&(machine, session)| chosen.remove(&(machine, std::ptr::from_ref(session))))
        .collect()
}

#[cfg(test)]
mod tests;
