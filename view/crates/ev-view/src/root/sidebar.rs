//! The sidebar's rows: the projects across machines, the routines, and
//! the cluster of machines, laid out as plain values that its list draws
//! only while in view, in an order that background activity cannot change.

use std::collections::HashSet;
use std::fmt;
use std::hash::Hash;

use ev_client::SessionInfo;
use gpui::{AnyElement, Context, ListOffset, ParentElement, Styled, div, list, prelude::*, px};

use super::Root;
use super::ancestry::{Forest, Gutter};
use super::empty::Facts;
use super::listing::{Entry, Keys, Slot, archived, entries, live_count, newest};
use crate::attention::{self, Mark};
use crate::cards::drag_region;
use crate::crumbs::Reveal;
use crate::feed::MachineSessions;
use crate::theme;

impl Root {
    /// Redraws the dots as often as the moving ones drawn last ask, and
    /// not at all when none moves.
    fn sync_breath(&mut self, cx: &mut Context<Self>) {
        let want = self.frames.get();
        if self.breath.as_ref().map(|(every, _)| *every) == want {
            return;
        }
        let halos = self.halos.downgrade();
        self.breath = want.map(|every| {
            let task = cx.spawn(async move |_, cx| {
                loop {
                    let now = cx.background_executor().now();
                    let Ok(pause) = halos.update(cx, |halos, cx| {
                        let pause = halos.due(now, every);
                        if pause.is_zero() {
                            cx.notify();
                        }
                        pause
                    }) else {
                        return;
                    };
                    let pause = if pause.is_zero() { every } else { pause };
                    cx.background_executor().timer(pause).await;
                }
            });
            (every, task)
        });
    }

    /// Notes that a dot of `mark` is drawn this frame.
    pub(super) fn drawn(&self, mark: Mark) {
        if let Some(every) = attention::frame_interval([mark]) {
            let fastest = self.frames.get().map_or(every, |f| f.min(every));
            self.frames.set(Some(fastest));
        }
    }

    /// Unfolds a project or the cluster, and scrolls the sidebar there.
    pub(super) fn reveal_place(&mut self, place: Reveal, cx: &mut Context<Self>) {
        match &place {
            Reveal::Project(key) => {
                self.projects_folded = false;
                self.opened.insert(Group::project(key.clone()));
            }
            Reveal::Cluster => self.cluster_folded = false,
        }
        self.scroll_to = Some(place);
        cx.notify();
    }

    /// Opens the project and parent that hold a session, in both sections,
    /// so the sidebar shows it.
    pub(super) fn reveal(&mut self, machine: &str, id: &str) {
        let Ok(machines) = &self.machines else {
            return;
        };
        let all = entries(machines);
        let Some(&entry) = all.iter().find(|(m, s)| *m == machine && s.id == id) else {
            return;
        };
        let keys = Keys::new(&all);
        let local: Vec<Entry> = all.iter().copied().filter(|(m, _)| *m == machine).collect();
        let projects: Vec<Entry> = all
            .iter()
            .copied()
            .filter(|(_, s)| s.routine.is_none())
            .collect();
        for (scope, owner) in [(&projects, None), (&local, Some(machine.to_string()))] {
            if owner.is_none() && entry.1.routine.is_some() {
                continue;
            }
            // ordinary roots need no forest: tab switching is a hot path.
            let (top, closed) = if super::ancestry::origin(entry).is_none() {
                (entry, archived(entry.1))
            } else {
                let forest = Forest::new(scope, &self.seen, None);
                let Some(i) = forest.find(entry) else {
                    continue;
                };
                let top = forest.root(i);
                let mut parent = forest.parents[i];
                while let Some(p) = parent {
                    let (m, s) = forest.entries[p];
                    self.unfolded.insert((m.to_string(), s.id.clone()));
                    parent = forest.parents[p];
                }
                (forest.entries[top], forest.gone[top])
            };
            let group = Group {
                machine: owner.clone(),
                key: keys.of(top.1),
            };
            if closed {
                self.archives.insert(Archive::Projects(owner));
                self.archives.insert(Archive::Sessions(group.clone()));
            }
            self.opened.insert(group);
        }
        self.projects_folded = false;
    }

    pub(super) fn sidebar(
        &mut self,
        scroll_to: Option<&Reveal>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let bar = drag_region("sidebar-bar").h(px(theme::BAR)).flex_none();
        let (rows, at) = self.side_rows(scroll_to);
        self.splice_side(rows);
        if let Some(at) = at {
            self.sidebar_list.scroll_to(ListOffset {
                item_ix: at,
                offset_in_item: px(0.),
            });
        }
        let root = cx.entity().downgrade();
        let rows = list(self.sidebar_list.clone(), move |ix, _, cx| {
            root.update(cx, |root, cx| root.side_row(ix, cx))
                .unwrap_or_else(|_| div().into_any_element())
        })
        .flex_1()
        .pb_4();
        let list = div()
            .id("sidebar")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(rows);
        // the root sizes the cached view; a full width follows its edge.
        div()
            .w_full()
            .h_full()
            .flex()
            .flex_col()
            .bg(theme::panel())
            .border_r_1()
            .border_color(theme::border())
            .child(bar)
            .child(list)
            .into_any_element()
    }

    /// Replaces the listing. Rows address conversations by their place in
    /// it, so the conversation at the top is noted first, by identity; the
    /// earliest note stands until the rows are rebuilt.
    pub(super) fn replace_listing(&mut self, update: Result<Vec<MachineSessions>, String>) {
        if self.side_anchor.is_none() {
            self.side_anchor = self.top_conversation();
        }
        self.machines = update;
    }

    fn top_conversation(&self) -> Option<SideAnchor> {
        let row = self
            .side
            .get(self.sidebar_list.logical_scroll_top().item_ix)?;
        let Side::Session { at: (mi, si), .. } = row.side else {
            return None;
        };
        let m = self.machines.as_ref().ok()?.get(mi)?;
        let s = m.sessions.as_ref().ok()?.get(si)?;
        Some(SideAnchor {
            indent: row.indent.to_bits(),
            machine: m.server.machine.clone(),
            id: s.id.clone(),
        })
    }

    /// Whether `row` shows the noted conversation, at the same depth, so
    /// Projects and Cluster occurrences stay apart.
    fn shows(&self, row: &SideRow, anchor: &SideAnchor) -> bool {
        let Side::Session { at: (mi, si), .. } = row.side else {
            return false;
        };
        row.indent.to_bits() == anchor.indent
            && self
                .machines
                .as_ref()
                .ok()
                .and_then(|ms| ms.get(mi))
                .is_some_and(|m| {
                    m.server.machine == anchor.machine
                        && m.sessions
                            .as_ref()
                            .ok()
                            .and_then(|ss| ss.get(si))
                            .is_some_and(|s| s.id == anchor.id)
                })
    }

    /// Has the list measure only the rows that changed. A reader whose
    /// top row stays keeps it in place, wherever it moved.
    fn splice_side(&mut self, rows: Vec<SideRow>) {
        let anchor = self.side_anchor.take();
        let old = &self.side;
        let prefix = old.iter().zip(&rows).take_while(|(a, b)| a == b).count();
        let room = old.len().min(rows.len()) - prefix;
        let suffix = old
            .iter()
            .rev()
            .zip(rows.iter().rev())
            .take(room)
            .take_while(|(a, b)| a == b)
            .count();
        if prefix + suffix != old.len() || old.len() != rows.len() {
            let range = prefix..old.len() - suffix;
            let new = &rows[prefix..rows.len() - suffix];
            let top = self.sidebar_list.logical_scroll_top();
            let keep = old
                .get(top.item_ix)
                .filter(|_| range.contains(&top.item_ix))
                .and_then(|row| match &anchor {
                    // the old addresses name the old listing; follow identity.
                    Some(anchor) => new.iter().position(|r| self.shows(r, anchor)),
                    None => new.iter().position(|r| r.same_place(row)),
                })
                .map(|at| ListOffset {
                    item_ix: prefix + at,
                    offset_in_item: top.offset_in_item,
                });
            self.sidebar_list.splice(range, new.len());
            if let Some(top) = keep {
                self.sidebar_list.scroll_to(top);
            }
        }
        self.side = rows;
    }

    /// The sidebar's rows: the projects across machines, then the cluster
    /// of machines, each under a header that folds it; and where `place`
    /// is among them.
    pub(super) fn side_rows(&self, place: Option<&Reveal>) -> (Vec<SideRow>, Option<usize>) {
        let mut out = Vec::new();
        out.extend(self.setups.iter().map(|s| {
            SideRow::new(
                0.,
                Side::Setup {
                    id: s.id.clone(),
                    title: s.title.clone(),
                    state: s.state,
                },
            )
        }));
        let machines = match &self.machines {
            Err(why) => {
                out.push(SideRow::new(0., Side::Message(why.clone(), true)));
                return (out, None);
            }
            Ok(machines) if machines.is_empty() => {
                let looking = "Looking for ev servers".to_string();
                out.push(SideRow::new(0., Side::Message(looking, false)));
                return (out, None);
            }
            Ok(machines) => machines,
        };
        let at = locate(machines);
        let mut all = entries(machines);
        let keys = Keys::new(&all);
        let needing = self.needing(&all);
        // the empty pane draws after the sidebar and says the same.
        *self.facts.borrow_mut() = Some(Facts {
            waiting: needing,
            start: self.start_of(&all, &keys),
        });
        super::listing::sort_created(&mut all);
        let open = !self.projects_folded;
        out.push(SideRow::new(0., Side::Projects { open, needing }));
        let mut found = None;
        if !self.projects_folded {
            let find = match place {
                Some(Reveal::Project(key)) => Some(key.as_str()),
                _ => None,
            };
            // a routine's runs show under it, not among the projects.
            let projects: Vec<Entry> = all
                .iter()
                .copied()
                .filter(|(_, s)| s.routine.is_none())
                .collect();
            found = self.group_rows(&projects, &keys, None, find, &at, &mut out);
            out.push(SideRow::new(INDENT, Side::NewGeneral));
            out.push(SideRow::new(INDENT, Side::NewDirectory));
            out.push(SideRow::new(INDENT, Side::ManageProjects));
        }
        self.routine_rows(&all, &at, &mut out);
        out.push(SideRow::new(0., Side::ArchiveLibrary));
        if place == Some(&Reveal::Cluster) {
            found = Some(out.len());
        }
        let open = !self.cluster_folded;
        out.push(SideRow::new(0., Side::Cluster { open }));
        if !self.cluster_folded {
            for mi in 0..machines.len() {
                self.machine_rows(mi, &all, &keys, &at, &mut out);
            }
        }
        (out, found)
    }

    /// The projects of `all`, across machines or on `machine`, sorted
    /// alphabetically, each a header that folds its sessions,
    /// then a row for those whose sessions all closed; and where the
    /// header of the project keyed `find` is.
    fn group_rows(
        &self,
        all: &[Entry],
        keys: &Keys,
        machine: Option<&str>,
        find: Option<&str>,
        at: &Located,
        out: &mut Vec<SideRow>,
    ) -> Option<usize> {
        let indent = INDENT * if machine.is_some() { 2. } else { 1. };
        let list = Archive::Projects(machine.map(str::to_string));
        let shown = self.archives.contains(&list);
        let forest = all
            .iter()
            .any(|&e| super::ancestry::origin(e).is_some())
            .then(|| Forest::new(all, &self.seen, self.selected.as_ref()));
        let top = forest.as_ref().map_or_else(
            || all.to_vec(),
            |f| f.roots.iter().map(|&i| f.entries[i]).collect(),
        );
        let mut found = None;
        let (groups, registered) = super::listing::configured_groups(
            &top,
            keys,
            self.machines.as_deref().unwrap_or_default(),
            machine,
        );
        for slot in super::listing::project_slots(groups, shown, &registered) {
            let (key, members) = match slot {
                Slot::Archived(n) => {
                    let label = archived_projects(n);
                    let archive = list.clone();
                    out.push(SideRow::new(
                        indent,
                        Side::Archived {
                            archive,
                            label,
                            shown,
                        },
                    ));
                    continue;
                }
                Slot::Project(key, members) => (key, members),
            };
            if find == Some(key.as_str()) {
                found = Some(out.len());
            }
            let group = Group {
                machine: machine.map(str::to_string),
                key,
            };
            let open = self.opened.contains(&group);
            let (needing, running) = forest
                .as_ref()
                .map_or_else(|| self.tally(&members), |f| f.tally(&members));
            out.push(SideRow::new(
                indent,
                Side::Project {
                    group: group.clone(),
                    count: (live_count(&members), needing),
                    // the rows' dots say it while the project is open.
                    running: running && !open,
                    open,
                },
            ));
            if !open {
                continue;
            }
            // only a project across machines places its new sessions.
            let auto = machine
                .is_none()
                .then(|| self.placements.projects.get(&group.key)?.auto())
                .flatten()
                .map(|c| (c.machine.clone(), c.cwd.clone().unwrap_or_default()));
            let new = Side::New {
                group: group.clone(),
                at: if members.is_empty() || group.key == super::listing::GENERAL_KEY {
                    (usize::MAX, 0)
                } else {
                    at.of(newest(&members))
                },
                auto,
            };
            out.push(SideRow::new(indent + INDENT, new));
            let archive = Archive::Sessions(group);
            self.session_rows(&members, forest.as_ref(), archive, indent + INDENT, at, out);
        }
        found
    }

    /// A machine's row, then its sessions grouped by project when open.
    fn machine_rows(
        &self,
        mi: usize,
        all: &[Entry],
        keys: &Keys,
        at: &Located,
        out: &mut Vec<SideRow>,
    ) {
        let m = &self.machines.as_ref().expect("listed machines")[mi];
        out.push(SideRow::new(INDENT, Side::Machine(mi)));
        if !self.opened_machines.contains(&m.server.machine) {
            return;
        }
        if m.sessions.is_err() {
            out.push(SideRow::new(2. * INDENT, Side::MachineError(mi)));
            return;
        }
        let machine = m.server.machine.as_str();
        let mine: Vec<Entry> = all.iter().copied().filter(|(m, _)| *m == machine).collect();
        self.group_rows(&mine, keys, Some(machine), None, at, out);
    }

    /// A project's sessions: the live ones, then a row that shows the
    /// archived ones, which follow when the reader asked to see them.
    pub(super) fn session_rows(
        &self,
        members: &[Entry],
        forest: Option<&Forest>,
        archive: Archive,
        indent: f32,
        at: &Located,
        out: &mut Vec<SideRow>,
    ) {
        // keep unrelated projects compact even when another project has branches.
        let forest = forest.filter(|f| members.iter().any(|&entry| f.related(entry)));
        let live = || members.iter().copied().filter(|e| !archived(e.1));
        let mut live_count = 0;
        for entry in live() {
            live_count += 1;
            self.family_rows(entry, forest, indent, at, out);
        }
        let gone = members.len() - live_count;
        if gone == 0 {
            return;
        }
        let shown = self.archives.contains(&archive);
        // a project whose sessions all closed shows them without asking.
        if live_count > 0 {
            let label = format!("{gone} archived");
            out.push(SideRow::new(
                indent,
                Side::Archived {
                    archive,
                    label,
                    shown,
                },
            ));
        }
        if live_count == 0 || shown {
            for entry in members.iter().copied().filter(|e| archived(e.1)) {
                self.family_rows(entry, forest, indent, at, out);
            }
        }
    }

    fn family_rows(
        &self,
        entry: Entry,
        forest: Option<&Forest>,
        indent: f32,
        at: &Located,
        out: &mut Vec<SideRow>,
    ) {
        let Some(forest) = forest else {
            self.session_tree(entry, &[], indent, at, out);
            return;
        };
        let Some(root) = forest.find(entry) else {
            return;
        };
        for branch in forest.rows(root, &self.unfolded, &self.seen) {
            let i = branch.index;
            self.drawn(branch.gutter.mark);
            let mut row = SideRow::new(
                indent,
                Side::Session {
                    at: at.of(forest.entries[i]),
                    kids: branch.descendants,
                    unfolded: branch.open,
                    parent_gone: forest.gone[i] && !archived(forest.entries[i].1),
                },
            );
            row.gutter = Some(branch.gutter);
            out.push(row);
        }
    }

    /// Routine runs keep their own listing scope, without project descendants.
    pub(super) fn session_tree(
        &self,
        entry: Entry,
        _: &[Entry],
        indent: f32,
        at: &Located,
        out: &mut Vec<SideRow>,
    ) {
        self.drawn(attention::mark(entry.0, entry.1, Some(&self.seen)));
        out.push(SideRow::new(
            indent,
            Side::Session {
                at: at.of(entry),
                kids: 0,
                unfolded: false,
                parent_gone: false,
            },
        ));
    }

    /// Draws the sidebar for its own view: the moving dots it draws
    /// decide how often the halos redraw.
    pub(super) fn draw_sidebar(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let _trace = crate::perf::span(c"sidebar");
        let scroll_to = self.scroll_to.take();
        self.spots.borrow_mut().clear();
        self.frames.set(None);
        let sidebar = self.sidebar(scroll_to.as_ref(), cx);
        self.sync_breath(cx);
        sidebar
    }
}

/// The sidebar's padding on each side of its rows.
pub(super) const SIDE_PAD: f32 = 12.;

/// The height of the sidebar's navigation rows: machines, projects,
/// sessions, setups and routines.
pub(super) const ROW_HEIGHT: f32 = 32.;

/// The height of its quieter rows: section headers and the rows that
/// show archived or new things.
pub(super) const MINOR_ROW_HEIGHT: f32 = 28.;

/// How far a group's rows sit in from their header's text.
pub(super) const INDENT: f32 = 16.;

/// A row of the sidebar's list. The list draws only the rows in view, so
/// a row holds what draws it, not elements.
/// The conversation a reader had at the top of the sidebar, by machine and
/// id, and the depth of its row.
pub(super) struct SideAnchor {
    indent: u32,
    machine: String,
    id: String,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct SideRow {
    pub(super) indent: f32,
    pub(super) side: Side,
    pub(super) gutter: Option<Gutter>,
}

impl SideRow {
    pub(super) fn new(indent: f32, side: Side) -> Self {
        Self {
            indent,
            side,
            gutter: None,
        }
    }

    /// Matches a reader's place, not mutable counts or lookup indices.
    fn same_place(&self, other: &Self) -> bool {
        // fixed indent levels distinguish Projects from Cluster occurrences.
        if self.indent.to_bits() != other.indent.to_bits() {
            return false;
        }
        match (&self.side, &other.side) {
            // within one feed, an address names one conversation.
            (Side::Session { at: a, .. }, Side::Session { at: b, .. }) => a == b,
            (Side::Project { group: a, .. }, Side::Project { group: b, .. })
            | (Side::New { group: a, .. }, Side::New { group: b, .. }) => a == b,
            (Side::Archived { archive: a, .. }, Side::Archived { archive: b, .. }) => a == b,
            (Side::Projects { .. }, Side::Projects { .. })
            | (Side::Cluster { .. }, Side::Cluster { .. })
            | (Side::Routines { .. }, Side::Routines { .. }) => true,
            _ => self.side == other.side,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum Side {
    /// A new session the server still prepares.
    Setup {
        id: String,
        title: String,
        state: super::starting::State,
    },
    /// Why there is nothing to list, and whether it went wrong.
    Message(String, bool),
    /// The Projects section's header, and how many sessions in it need
    /// the reader.
    Projects {
        open: bool,
        needing: usize,
    },
    Cluster {
        open: bool,
    },
    Project {
        group: Group,
        /// The live sessions and those that need the reader.
        count: (usize, usize),
        /// Folded with a session that runs, needing nothing.
        running: bool,
        open: bool,
    },
    Archived {
        archive: Archive,
        label: String,
        shown: bool,
    },
    /// A row that starts a session: in a project across machines, where
    /// Auto places it, or else where `at` runs.
    New {
        group: Group,
        at: At,
        auto: Option<(String, String)>,
    },
    Session {
        at: At,
        kids: usize,
        unfolded: bool,
        parent_gone: bool,
    },
    Machine(usize),
    MachineError(usize),
    /// The Routines section's header, open or folded, and how many
    /// routines it holds.
    Routines {
        open: bool,
        count: usize,
    },
    NewRoutine,
    ArchiveLibrary,
    /// Opens the page that edits the machines' project catalogs.
    ManageProjects,
    /// Opens the page that starts a session in any directory.
    NewDirectory,
    /// Starts a project-free session on the local or selected machine.
    NewGeneral,
    /// A routine by the index of its machine and its index there.
    Routine {
        mi: usize,
        ri: usize,
        open: bool,
    },
}

/// A project's sessions under a header: across machines, or on one
/// machine when `machine` names it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct Group {
    pub(super) machine: Option<String>,
    pub(super) key: String,
}

impl Group {
    pub(super) fn project(key: String) -> Self {
        Self { machine: None, key }
    }
}

impl fmt::Display for Group {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match &self.machine {
            None => write!(f, "p/{}", self.key),
            Some(machine) => write!(f, "m/{machine}/{}", self.key),
        }
    }
}

/// A list whose archived rows show only when the reader asks.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) enum Archive {
    /// The projects whose sessions all closed, across machines or on
    /// one machine.
    Projects(Option<String>),
    /// A group's closed sessions.
    Sessions(Group),
}

impl fmt::Display for Archive {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Archive::Projects(None) => f.write_str("projects"),
            Archive::Projects(Some(machine)) => write!(f, "m/{machine}"),
            Archive::Sessions(group) => group.fmt(f),
        }
    }
}

/// A listed session by the index of its machine and its index there.
pub(super) type At = (usize, usize);

/// Where each listed session is: the address range of each machine's
/// listing, so a session's place follows from its address.
pub(super) struct Located(Vec<std::ops::Range<*const SessionInfo>>);

impl Located {
    pub(super) fn of(&self, (_, s): Entry) -> At {
        let at = std::ptr::from_ref(s);
        self.0
            .iter()
            .enumerate()
            .find(|(_, range)| range.contains(&at))
            .map_or((usize::MAX, 0), |(mi, range)| {
                let offset = at as usize - range.start as usize;
                (mi, offset / std::mem::size_of::<SessionInfo>())
            })
    }
}

fn locate(machines: &[MachineSessions]) -> Located {
    Located(
        machines
            .iter()
            .map(|m| match &m.sessions {
                Ok(sessions) => sessions.as_ptr_range(),
                Err(_) => std::ptr::null()..std::ptr::null(),
            })
            .collect(),
    )
}

pub(super) fn toggle<T: Eq + Hash>(set: &mut HashSet<T>, key: T) {
    if !set.remove(&key) {
        set.insert(key);
    }
}

/// The label of the row that holds `n` archived projects.
fn archived_projects(n: usize) -> String {
    if n == 1 {
        "1 archived project".into()
    } else {
        format!("{n} archived projects")
    }
}

#[cfg(test)]
mod ordering_tests {
    use super::super::fixture;
    use super::*;
    use crate::attention::Seen;

    fn session(id: &str, repo: &str, created: i64, updated: i64) -> SessionInfo {
        serde_json::from_value(serde_json::json!({
            "id": id, "cwd": format!("/work/{id}"), "repo": repo,
            "status": "idle", "created": fixture::at(created),
            "updated": fixture::at(updated),
        }))
        .unwrap()
    }

    fn open(root: &mut Root) {
        root.opened_machines.insert("mac".into());
        for key in ["host/alpha", "host/beta", "host/empty"] {
            for machine in [None, Some("mac".into())] {
                let group = Group {
                    machine,
                    key: key.into(),
                };
                root.opened.insert(group.clone());
                root.archives.insert(Archive::Sessions(group));
            }
        }
        root.archives.insert(Archive::Projects(None));
        root.archives.insert(Archive::Projects(Some("mac".into())));
    }

    fn order(root: &Root) -> Vec<String> {
        let machines = root.machines.as_ref().unwrap();
        root.side_rows(None)
            .0
            .into_iter()
            .filter_map(|row| match row.side {
                Side::Project { group, .. } => Some(format!("project/{group}")),
                Side::Session { at: (mi, si), .. } => {
                    Some(machines[mi].sessions.as_ref().unwrap()[si].id.clone())
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn sidebar_order_survives_background_updates_and_feed_reordering() {
        let mut cx = gpui::TestAppContext::single();
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| {
            let mut root = Root::with_feed(None, rx, Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing(
                [
                    session("old", "host/alpha", 90, 10),
                    session("new", "host/alpha", 60, 20),
                    session("other", "host/beta", 30, 1),
                ]
                .into_iter(),
            ));
            open(&mut root);
            root
        });
        root.update(&mut cx, |root, _| {
            let before = order(root);
            assert_eq!(
                before,
                [
                    "project/p/host/alpha",
                    "new",
                    "old",
                    "project/p/host/beta",
                    "other",
                    "project/m/mac/host/alpha",
                    "new",
                    "old",
                    "project/m/mac/host/beta",
                    "other",
                ]
            );
            let sessions = root.machines.as_mut().unwrap()[0]
                .sessions
                .as_mut()
                .unwrap();
            sessions[0].updated = fixture::at(0);
            sessions[0].status = "running".into();
            sessions[0].title = "A renamed conversation".into();
            sessions.reverse();
            assert_eq!(order(root), before);
            let machines = root.machines.as_ref().unwrap();
            for row in root.side_rows(None).0 {
                if let Side::New {
                    group,
                    at: (mi, si),
                    ..
                } = row.side
                    && group.key == "host/alpha"
                {
                    assert_eq!(
                        machines[mi].sessions.as_ref().unwrap()[si].id,
                        "old",
                        "placement still follows recent activity"
                    );
                }
            }
        });
    }

    #[test]
    fn folded_project_says_a_session_runs() {
        let mut cx = gpui::TestAppContext::single();
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| {
            let mut root = Root::with_feed(None, rx, Seen::new(fixture::at(150)), cx);
            let mut running = session("busy", "host/alpha", 10, 10);
            running.status = "running".into();
            root.machines = Ok(fixture::listing(
                [running, session("calm", "host/beta", 20, 20)].into_iter(),
            ));
            root
        });
        root.update(&mut cx, |root, _| {
            let marks = |root: &Root| {
                root.side_rows(None)
                    .0
                    .into_iter()
                    .filter_map(|row| match row.side {
                        Side::Project { group, running, .. } if group.machine.is_none() => {
                            Some((group.key, running))
                        }
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            };
            assert_eq!(
                marks(root),
                [
                    ("host/alpha".to_string(), true),
                    ("host/beta".to_string(), false)
                ]
            );
            root.opened.insert(Group::project("host/alpha".into()));
            assert_eq!(marks(root)[0], ("host/alpha".to_string(), false));
        });
    }

    #[test]
    fn sidebar_scroll_anchor_survives_feed_reordering() {
        let mut cx = gpui::TestAppContext::single();
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| {
            let mut root = Root::with_feed(None, rx, Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing(
                [
                    session("a", "host/alpha", 10, 10),
                    session("b", "host/alpha", 20, 20),
                    session("c", "host/alpha", 30, 30),
                ]
                .into_iter(),
            ));
            open(&mut root);
            root
        });
        root.update(&mut cx, |root, _| {
            // the same session appears under Projects and under its machine.
            for occurrence in 0..2 {
                let rows = root.side_rows(None).0;
                root.splice_side(rows);
                let item_ix = root
                    .side
                    .iter()
                    .enumerate()
                    .filter_map(|(i, row)| {
                        let Side::Session { at: (mi, si), .. } = row.side else {
                            return None;
                        };
                        let machines = root.machines.as_ref().unwrap();
                        (machines[mi].sessions.as_ref().unwrap()[si].id == "b").then_some(i)
                    })
                    .nth(occurrence)
                    .unwrap();
                root.sidebar_list.scroll_to(ListOffset {
                    item_ix,
                    offset_in_item: px(7.),
                });
                // a new listing, in another order, replaces the old one.
                let mut machines = root.machines.clone();
                machines.as_mut().unwrap()[0]
                    .sessions
                    .as_mut()
                    .unwrap()
                    .rotate_right(1);
                root.replace_listing(machines);
                let rows = root.side_rows(None).0;
                root.splice_side(rows);
                let top = root.sidebar_list.logical_scroll_top();
                assert_eq!(
                    top.item_ix, item_ix,
                    "the same conversation stays at the top"
                );
                assert_eq!(top.offset_in_item, px(7.), "the partial row stays in place");
            }
        });
    }

    #[test]
    fn configured_project_keeps_its_slot_when_its_first_session_arrives() {
        let mut cx = gpui::TestAppContext::single();
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| {
            let mut root = Root::with_feed(None, rx, Seen::new(fixture::at(150)), cx);
            let mut machines = fixture::listing([session("beta", "host/beta", 60, 10)].into_iter());
            machines[0].projects = Ok(vec![ev_client::ConfiguredProject {
                alias: "alpha".into(),
                repository: "https://host/alpha".into(),
                base_branch: "main".into(),
                repository_key: "host/alpha".into(),
                endpoint_hash: "hash".into(),
            }]);
            root.machines = Ok(machines);
            open(&mut root);
            root
        });
        root.update(&mut cx, |root, _| {
            let projects = |root: &Root| {
                order(root)
                    .into_iter()
                    .filter(|s| s.starts_with("project/"))
                    .collect::<Vec<_>>()
            };
            let before = projects(root);
            assert_eq!(before[0], "project/p/host/alpha");
            root.machines.as_mut().unwrap()[0]
                .sessions
                .as_mut()
                .unwrap()
                .push(session("first", "host/alpha", 0, 0));
            assert_eq!(projects(root), before);
        });
    }

    #[test]
    fn new_sessions_enter_by_creation_without_promoting_their_project() {
        let mut cx = gpui::TestAppContext::single();
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| {
            let mut root = Root::with_feed(None, rx, Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing(
                [
                    session("alpha", "host/alpha", 90, 1),
                    session("old", "host/beta", 60, 10),
                    session("new", "host/beta", 0, 20),
                ]
                .into_iter(),
            ));
            open(&mut root);
            root
        });
        root.update(&mut cx, |root, _| {
            assert_eq!(
                &order(root)[..5],
                [
                    "project/p/host/alpha",
                    "alpha",
                    "project/p/host/beta",
                    "new",
                    "old",
                ]
            );
        });
    }

    #[test]
    fn child_and_archived_siblings_keep_creation_order() {
        let mut cx = gpui::TestAppContext::single();
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| {
            let mut root = Root::with_feed(None, rx, Seen::new(fixture::at(150)), cx);
            let mut older = session("older-child", "host/beta", 60, 0);
            older.parent = Some(ev_protocol::Parent {
                session: "parent".into(),
                machine: "mac".into(),
                call: "c".into(),
            });
            let mut newer = session("newer-child", "host/beta", 30, 10);
            newer.parent = older.parent.clone();
            let mut archived = session("archived", "host/alpha", 1, 1);
            archived.status = "closed".into();
            root.machines = Ok(fixture::listing(
                [
                    session("parent", "host/alpha", 90, 20),
                    older,
                    newer,
                    archived,
                ]
                .into_iter(),
            ));
            root.unfolded.insert(("mac".into(), "parent".into()));
            open(&mut root);
            root
        });
        root.update(&mut cx, |root, _| {
            let before = order(root);
            assert_eq!(
                &before[..5],
                [
                    "project/p/host/alpha",
                    "parent",
                    "newer-child",
                    "older-child",
                    "archived",
                ]
            );
            let sessions = root.machines.as_mut().unwrap()[0]
                .sessions
                .as_mut()
                .unwrap();
            sessions[1].updated = fixture::at(-1);
            sessions.reverse();
            assert_eq!(order(root), before);
            root.archives
                .remove(&Archive::Sessions(Group::project("host/alpha".into())));
            assert!(!order(root)[..4].contains(&"archived".to_string()));
        });
    }

    #[test]
    fn routine_run_cutoff_uses_creation_not_latest_activity() {
        let mut cx = gpui::TestAppContext::single();
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| {
            let mut root = Root::with_feed(None, rx, Seen::new(fixture::at(150)), cx);
            let runs = (0..10).map(|i| {
                let mut s = session(&format!("run-{i}"), "host/alpha", i, 10 - i);
                s.routine = Some(ev_client::RoutineRun {
                    id: "routine".into(),
                    name: "Task".into(),
                    source: None,
                });
                s
            });
            let mut machines = fixture::listing(runs);
            machines[0].routines.push(ev_client::Routine {
                id: "routine".into(),
                name: "Task".into(),
                ..Default::default()
            });
            root.machines = Ok(machines);
            root.routine_folds
                .open
                .insert(("mac".into(), "routine".into()));
            root
        });
        root.update(&mut cx, |root, _| {
            let before = order(root);
            assert_eq!(
                before,
                (0..8).map(|i| format!("run-{i}")).collect::<Vec<_>>()
            );
            let sessions = root.machines.as_mut().unwrap()[0]
                .sessions
                .as_mut()
                .unwrap();
            sessions[9].updated = fixture::at(-1);
            sessions.reverse();
            assert_eq!(order(root), before);
        });
    }
}

#[cfg(test)]
mod ancestry_regression_tests {
    use super::super::fixture;
    use super::*;
    use crate::attention::Seen;

    pub(super) fn family() -> Vec<SessionInfo> {
        let make = |id: &str| {
            serde_json::from_value::<SessionInfo>(serde_json::json!({
                "id": id, "cwd": "/tmp/ancestry", "repo": "host/family", "title": id,
                "status": "idle", "updated": fixture::at(1), "created": fixture::at(10),
            }))
            .unwrap()
        };
        let root = make("root");
        let mut child = make("child");
        child.parent = Some(ev_protocol::Parent {
            session: "root".into(),
            machine: "mac".into(),
            call: "c".into(),
        });
        let mut deep = make("deep");
        deep.parent = Some(ev_protocol::Parent {
            session: "child".into(),
            machine: "mac".into(),
            call: "d".into(),
        });
        let mut fork = make("fork");
        fork.fork = Some(ev_protocol::Fork {
            session: "root".into(),
            seq: 3,
        });
        let mut aside = make("aside");
        aside.fork = Some(ev_protocol::Fork {
            session: "fork".into(),
            seq: 3,
        });
        aside.aside = Some(serde_json::from_value(serde_json::json!({"policy":"fixed", "request_hash":"fixture", "display_cwd":"/tmp/ancestry"})).unwrap());
        vec![root, child, deep, fork, aside]
    }

    #[test]
    fn sidebar_reveals_every_ancestor_and_lists_mixed_descendants() {
        let mut cx = gpui::TestAppContext::single();
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| {
            let mut root = Root::with_feed(None, rx, Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing(family().into_iter()));
            root.reveal("mac", "deep");
            root.reveal("mac", "aside");
            root
        });
        root.update(&mut cx, |root, _| {
            assert!(root.unfolded.contains(&("mac".into(), "root".into())));
            assert!(root.unfolded.contains(&("mac".into(), "child".into())));
            assert!(root.unfolded.contains(&("mac".into(), "fork".into())));
            let rows = root.side_rows(None).0;
            let ids = rows
                .iter()
                .filter_map(|row| match row.side {
                    Side::Session { at: (mi, si), .. } => Some(
                        root.machines.as_ref().unwrap()[mi]
                            .sessions
                            .as_ref()
                            .unwrap()[si]
                            .id
                            .as_str(),
                    ),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(ids.len(), 5);
            assert_eq!(ids[0], "root");
            assert!(ids.contains(&"deep"));
            let indents = rows
                .iter()
                .filter_map(|row| matches!(row.side, Side::Session { .. }).then_some(row.indent))
                .collect::<Vec<_>>();
            assert!(
                indents.iter().all(|i| i.to_bits() == indents[0].to_bits()),
                "row backgrounds share the family inset"
            );
        });
    }
}

#[cfg(test)]
mod ancestry_pointer_tests {
    use super::super::fixture;
    use super::*;
    use crate::attention::Seen;
    use gpui::{Modifiers, TestAppContext};

    #[gpui::test]
    fn ancestry_titles_indent_like_editor_and_fold_clicks_keep_selection(cx: &mut TestAppContext) {
        let (_, rx) = async_channel::bounded(1);
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = Root::with_feed(None, rx, Seen::new(fixture::at(150)), cx);
            let mut sessions = super::ancestry_regression_tests::family();
            let mut tail = sessions[2].clone();
            tail.id = "tail".into();
            tail.parent.as_mut().unwrap().session = "deep".into();
            sessions.push(tail);
            root.machines = Ok(fixture::listing(sessions.into_iter()));
            root.reveal("mac", "tail");
            root.reveal("mac", "aside");
            root.selected = Some(("mac".into(), "deep".into()));
            root
        });
        for width in [200., 380.] {
            cx.update(|_, cx| {
                let mut panes = crate::layout::Panes::of(cx);
                panes.sidebar = width;
                cx.set_global(panes);
            });
            root.update(cx, |_, cx| cx.notify());
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear();
            });
            let titles = [
                "session-title/mac/root",
                "session-title/mac/child",
                "session-title/mac/deep",
                "session-title/mac/fork",
                "session-title/mac/aside",
                "session-title/mac/tail",
            ]
            .map(|id| cx.debug_bounds(id).expect("visible title"));
            for (title, depth) in titles.iter().zip([0., 1., 2., 1., 2., 3.]) {
                assert_eq!(
                    title.left(),
                    titles[0].left() + px(depth * 14.),
                    "text follows the editor tree's indentation"
                );
            }
            assert!(
                titles
                    .iter()
                    .all(|t| t.size.width > px(0.) && t.right() < px(width)),
                "width {width}: {titles:?}"
            );
            for id in [
                "mac/root",
                "mac/child",
                "mac/deep",
                "mac/fork",
                "mac/aside",
                "mac/tail",
            ] {
                assert_eq!(cx.debug_bounds(id).unwrap().size.height, px(ROW_HEIGHT));
            }
        }
        let fold = cx.debug_bounds("kids/mac/child").expect("nested fold");
        cx.simulate_click(fold.center(), Modifiers::default());
        root.read_with(cx, |root, _| {
            assert_eq!(root.selected, Some(("mac".into(), "deep".into())));
            assert!(!root.unfolded.contains(&("mac".into(), "child".into())));
            assert!(
                root.side_rows(None)
                    .0
                    .iter()
                    .filter_map(|r| r.gutter.as_ref())
                    .all(|g| g.depth < 2 || g.kind == super::super::ancestry::Kind::Aside)
            );
        });
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear();
        });
        let fold = cx.debug_bounds("kids/mac/child").expect("collapsed fold");
        cx.simulate_click(fold.center(), Modifiers::default());
        root.read_with(cx, |root, _| {
            assert!(root.unfolded.contains(&("mac".into(), "child".into())));
        });
    }
}

#[cfg(test)]
mod ancestry_archive_tests {
    use super::super::fixture;
    use super::*;
    use crate::attention::Seen;

    #[test]
    fn provenance_never_adds_forks_or_asides_to_archive_targets() {
        let mut cx = gpui::TestAppContext::single();
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| {
            let mut root = Root::with_feed(None, rx, Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing(
                super::ancestry_regression_tests::family().into_iter(),
            ));
            root
        });
        root.update(&mut cx, |root, _| {
            let key = ("mac".into(), "root".into());
            let owned = root
                .archive_tree(&key)
                .into_iter()
                .map(|(k, _)| k.1)
                .collect::<HashSet<_>>();
            assert_eq!(
                owned,
                HashSet::from(["root".into(), "child".into(), "deep".into()])
            );
        });
    }

    #[test]
    fn live_fork_of_archived_ownership_stays_in_live_rows_without_duplication() {
        let mut cx = gpui::TestAppContext::single();
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| {
            let mut root = Root::with_feed(None, rx, Seen::new(fixture::at(150)), cx);
            let mut sessions = super::ancestry_regression_tests::family();
            sessions[0].status = "closed".into();
            sessions[3].fork.as_mut().unwrap().session = "child".into();
            sessions[4].parent = Some(ev_protocol::Parent {
                session: "fork".into(),
                call: "fixture".into(),
                machine: "mac".into(),
            });
            sessions[4].aside = None;
            sessions[4].fork = None;
            root.machines = Ok(fixture::listing(sessions.into_iter()));
            root.reveal("mac", "aside");
            root
        });
        root.update(&mut cx, |root, _| {
            for archives in [false, true] {
                if archives {
                    root.archives
                        .insert(Archive::Sessions(Group::project("host/family".into())));
                }
                let rows = root.side_rows(None).0;
                let sessions = root.machines.as_ref().unwrap()[0]
                    .sessions
                    .as_ref()
                    .unwrap();
                let ids = rows
                    .iter()
                    .filter_map(|row| match row.side {
                        Side::Session {
                            at: (_, si),
                            parent_gone,
                            ..
                        } => Some((sessions[si].id.as_str(), parent_gone)),
                        _ => None,
                    })
                    .collect::<Vec<_>>();
                assert_eq!(ids.iter().filter(|(id, _)| *id == "fork").count(), 1);
                assert!(ids.contains(&("fork", false)));
                assert!(ids.contains(&("aside", false)));
                if !archives {
                    assert!(!ids.iter().any(|(id, _)| *id == "root"));
                }
            }
        });
    }
}

#[cfg(test)]
mod ancestry_scope_tests {
    use super::super::fixture;
    use super::*;
    use crate::attention::Seen;

    #[test]
    fn fork_of_routine_reveals_its_own_project_scope() {
        let mut cx = gpui::TestAppContext::single();
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| {
            let mut root = Root::with_feed(None, rx, Seen::new(fixture::at(150)), cx);
            let mut sessions = super::ancestry_regression_tests::family();
            sessions[0].routine = Some(ev_client::RoutineRun {
                id: "workflow".into(),
                name: "Workflow".into(),
                source: None,
            });
            sessions[3].repo = "host/branch".into();
            sessions[3].cwd = "/tmp/branch".into();
            root.machines = Ok(fixture::listing(sessions.into_iter()));
            root.reveal("mac", "fork");
            root
        });
        root.read_with(&cx, |root, _| {
            assert!(root.opened.contains(&Group::project("host/branch".into())));
            let rows = root.side_rows(None).0;
            assert!(
                rows.iter()
                    .any(|row| matches!(row.side, Side::Session { at: (0, 3), .. }))
            );
        });
    }

    #[test]
    fn a_family_in_another_project_does_not_shift_unrelated_titles() {
        let mut cx = gpui::TestAppContext::single();
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| {
            let mut root = Root::with_feed(None, rx, Seen::new(fixture::at(150)), cx);
            let mut sessions = super::ancestry_regression_tests::family();
            sessions[2].parent = None;
            sessions[2].repo = "host/unrelated".into();
            root.machines = Ok(fixture::listing(sessions.into_iter()));
            root.reveal("mac", "deep");
            root.reveal("mac", "child");
            root
        });
        root.update(&mut cx, |root, _| {
            let before = root
                .side_rows(None)
                .0
                .into_iter()
                .find(|row| matches!(row.side, Side::Session { at: (0, 2), .. }))
                .unwrap();
            assert!(before.gutter.is_none());
            for session in root.machines.as_mut().unwrap()[0]
                .sessions
                .as_mut()
                .unwrap()
            {
                session.parent = None;
                session.fork = None;
                session.aside = None;
            }
            let after = root
                .side_rows(None)
                .0
                .into_iter()
                .find(|row| matches!(row.side, Side::Session { at: (0, 2), .. }))
                .unwrap();
            assert_eq!(before, after);
        });
    }
}

#[cfg(test)]
mod ancestry_status_tests {
    use super::super::fixture;
    use super::*;
    use crate::attention::Seen;
    use gpui::TestAppContext;

    fn draw(cx: &mut gpui::VisualTestContext) {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear();
        });
    }

    #[gpui::test]
    fn ancestry_status_halos_follow_the_left_nodes_without_inner_dots(cx: &mut TestAppContext) {
        let (_, rx) = async_channel::bounded(1);
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = Root::with_feed(None, rx, Seen::new(fixture::at(150)), cx);
            let mut sessions = super::ancestry_regression_tests::family();
            sessions[2].status = "question".into();
            sessions[3].status = "approval".into();
            sessions[4].status = "question".into();
            root.machines = Ok(fixture::listing(sessions.into_iter()));
            root.reveal("mac", "deep");
            root.reveal("mac", "aside");
            root
        });
        draw(cx);
        let titles = [
            "session-title/mac/deep",
            "session-title/mac/fork",
            "session-title/mac/aside",
        ]
        .map(|id| cx.debug_bounds(id).expect("pending conversation title"));
        root.read_with(cx, |root, _| {
            let spots = root.spots.borrow();
            assert_eq!(spots.len(), 3, "one halo target per pending conversation");
            for title in titles {
                let spot = spots
                    .iter()
                    .find(|s| s.bounds.center().y == title.center().y)
                    .expect("a halo on the same row");
                assert_eq!(
                    title.left() - spot.bounds.center().x,
                    px(15.5),
                    "the status belongs to the graph node, not a second inner dot"
                );
            }
        });
        let (halos, sidebar, positions) = root.read_with(cx, |root, _| {
            (
                root.halos.clone(),
                root.sidebar_view.clone(),
                root.spots
                    .borrow()
                    .iter()
                    .map(|s| s.bounds)
                    .collect::<Vec<_>>(),
            )
        });
        let renders = sidebar.read_with(cx, |sidebar, _| sidebar.renders);
        for _ in 0..10 {
            halos.update(cx, |_, cx| cx.notify());
        }
        assert_eq!(
            sidebar.read_with(cx, |sidebar, _| sidebar.renders),
            renders,
            "halo-only frames reuse the sidebar"
        );
        root.read_with(cx, |root, _| {
            assert_eq!(
                root.spots
                    .borrow()
                    .iter()
                    .map(|s| s.bounds)
                    .collect::<Vec<_>>(),
                positions
            );
        });
        let fold = cx.debug_bounds("kids/mac/child").expect("branch fold");
        cx.simulate_click(fold.center(), gpui::Modifiers::default());
        draw(cx);
        root.read_with(cx, |root, _| {
            assert_eq!(
                root.spots.borrow().len(),
                3,
                "hidden attention moves onto its collapsed ancestor"
            );
            assert!(root.breath.is_some(), "pending work keeps the halo clock");
        });
        root.update(cx, |root, cx| {
            for session in root.machines.as_mut().unwrap()[0]
                .sessions
                .as_mut()
                .unwrap()
            {
                session.status = "idle".into();
            }
            cx.notify();
        });
        draw(cx);
        root.read_with(cx, |root, _| {
            assert!(
                root.spots.borrow().is_empty(),
                "resolved work leaves no stale halo targets"
            );
            assert!(root.breath.is_none(), "resolved work stops the halo clock");
        });
    }
}

#[cfg(test)]
mod minimal_ancestry_tests {
    use super::super::fixture;
    use super::*;
    use crate::attention::Seen;
    use gpui::{Modifiers, TestAppContext};

    #[gpui::test]
    fn ancestry_metadata_is_hover_only_and_leading_chevron_keeps_title_space(
        cx: &mut TestAppContext,
    ) {
        let (_, rx) = async_channel::bounded(1);
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = Root::with_feed(None, rx, Seen::new(fixture::at(150)), cx);
            let mut sessions = super::ancestry_regression_tests::family();
            sessions[0].title =
                "A long conversation title that should use the available sidebar width".into();
            root.machines = Ok(fixture::listing(sessions.into_iter()));
            root.reveal("mac", "deep");
            root
        });
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear();
        });
        assert!(
            cx.debug_bounds("session-meta/mac/root").is_none(),
            "idle rows carry no timestamp or count"
        );
        let title = cx.debug_bounds("session-title/mac/root").expect("title");
        let fold = cx
            .debug_bounds("kids/mac/root")
            .expect("leading branch control");
        assert!(
            fold.right() <= title.left(),
            "the chevron belongs before the title"
        );
        let row = cx.debug_bounds("mac/root").unwrap();
        cx.simulate_mouse_move(row.center(), None, Modifiers::default());
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear();
        });
        assert!(
            cx.debug_bounds("session-meta/mac/root").is_some(),
            "hover reveals metadata"
        );
        assert!(
            cx.debug_bounds("session-title/mac/root")
                .unwrap()
                .size
                .width
                < title.size.width
        );
        cx.simulate_mouse_move(gpui::point(px(500.), px(500.)), None, Modifiers::default());
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear();
        });
        assert_eq!(
            cx.debug_bounds("session-title/mac/root")
                .unwrap()
                .size
                .width,
            title.size.width,
            "hidden metadata reserves no width"
        );
        root.read_with(cx, |root, _| {
            assert!(root.hover.is_none());
        });
    }
}

#[cfg(test)]
mod minimal_confirmation_tests {
    use super::super::{card, fixture};
    use super::*;
    use crate::attention::Seen;
    use gpui::TestAppContext;

    #[gpui::test]
    fn narrow_deep_row_keeps_armed_archive_control_inside_its_bounds(cx: &mut TestAppContext) {
        cx.update(|cx| crate::layout::Panes::drag_sidebar_to(200., crate::layout::SIDEBAR, cx));
        let (_, rx) = async_channel::bounded(1);
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = Root::with_feed(None, rx, Seen::new(fixture::at(150)), cx);
            let mut sessions = super::ancestry_regression_tests::family();
            let mut tail = sessions[2].clone();
            tail.id = "tail".into();
            tail.parent.as_mut().unwrap().session = "deep".into();
            sessions.push(tail);
            root.machines = Ok(fixture::listing(sessions.into_iter()));
            root.reveal("mac", "tail");
            root.armed = Some((("mac".into(), "tail".into()), card::Act::Archive));
            root
        });
        for machine_scope in [false, true] {
            root.update(cx, |root, cx| {
                root.projects_folded = machine_scope;
                root.cluster_folded = !machine_scope;
                root.opened_machines.insert("mac".into());
                root.sidebar_list.scroll_to(ListOffset {
                    item_ix: 0,
                    offset_in_item: px(0.),
                });
                cx.notify();
            });
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear();
            });
            let row = cx.debug_bounds("mac/tail").unwrap();
            let metadata = cx
                .debug_bounds("session-meta/mac/tail")
                .expect("armed confirmation survives without hover");
            let button = cx
                .debug_bounds("archive/mac/tail")
                .expect("fresh confirmation control");
            assert!(
                metadata.left() >= row.left() && metadata.right() <= row.right(),
                "confirmation remains inside a narrow row: {metadata:?} / {row:?}"
            );
            assert!(button.left() >= metadata.left() && button.right() <= metadata.right());
        }
        root.read_with(cx, |root, _| {
            assert!(root.selected.is_none());
            assert!(
                root.sending.is_empty(),
                "drawing a confirmation sends no mutation"
            );
        });
    }
}

#[cfg(test)]
mod hover_metadata_tests {
    use super::super::{card, fixture};
    use super::*;
    use crate::attention::Seen;
    use gpui::{Modifiers, TestAppContext, VisualTestContext};

    fn draw(cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear();
        });
    }

    #[gpui::test]
    fn hover_keeps_age_and_archive_separate_in_deep_narrow_rows(cx: &mut TestAppContext) {
        let (_, rx) = async_channel::bounded(1);
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = Root::with_feed(None, rx, Seen::new(fixture::at(150)), cx);
            let mut sessions = super::ancestry_regression_tests::family();
            let mut tail = sessions[3].clone();
            tail.id = "tail".into();
            tail.fork.as_mut().unwrap().session = "deep".into();
            let mut child = sessions[1].clone();
            child.id = "leaf".into();
            child.parent.as_mut().unwrap().session = "tail".into();
            sessions.extend([tail, child]);
            root.machines = Ok(fixture::listing(sessions.into_iter()));
            root.reveal("mac", "tail");
            root
        });
        for width in [380., crate::layout::SIDEBAR, 200.] {
            for machine_scope in [false, true] {
                cx.update(|_, cx| {
                    crate::layout::Panes::drag_sidebar_to(width, crate::layout::SIDEBAR, cx);
                });
                root.update(cx, |root, cx| {
                    root.projects_folded = machine_scope;
                    root.cluster_folded = !machine_scope;
                    root.opened_machines.insert("mac".into());
                    root.sidebar_list.scroll_to(ListOffset {
                        item_ix: 0,
                        offset_in_item: px(0.),
                    });
                    cx.notify();
                });
                draw(cx);
                let row = cx.debug_bounds("mac/tail").unwrap();
                let title = cx.debug_bounds("session-title/mac/tail").unwrap();
                cx.simulate_mouse_move(row.center(), None, Modifiers::default());
                draw(cx);
                let metadata = cx.debug_bounds("session-meta/mac/tail").unwrap();
                let age = cx
                    .debug_bounds("session-age/mac/tail")
                    .expect("hovered age");
                let button = cx.debug_bounds("archive/mac/tail").expect("hovered action");
                assert!(
                    age.right() <= button.left(),
                    "archive must not cover age: {age:?} / {button:?}"
                );
                assert!(
                    metadata.left() >= row.left() && metadata.right() <= row.right(),
                    "hover controls fit: {metadata:?} / {row:?}"
                );
                cx.simulate_mouse_move(button.center(), None, Modifiers::default());
                draw(cx);
                assert_eq!(
                    cx.debug_bounds("archive/mac/tail").unwrap(),
                    button,
                    "entering the action keeps its host stable"
                );
                root.read_with(cx, |root, _| {
                    assert_eq!(
                        root.hover,
                        Some(card::Hover::Session(("mac".into(), "tail".into())))
                    );
                });
                cx.simulate_mouse_move(gpui::point(px(500.), px(500.)), None, Modifiers::default());
                draw(cx);
                assert_eq!(
                    cx.debug_bounds("session-title/mac/tail")
                        .unwrap()
                        .size
                        .width,
                    title.size.width,
                    "leaving returns the metadata's title space"
                );
            }
        }
        root.read_with(cx, |root, _| {
            assert!(root.selected.is_none());
            assert!(root.sending.is_empty());
        });
    }
}
