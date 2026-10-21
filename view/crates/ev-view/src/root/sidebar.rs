//! The sidebar's rows: the projects across machines, the routines, and
//! the cluster of machines, laid out as plain values that its list draws
//! only while in view, in an order that background activity cannot change.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::hash::Hash;
use std::rc::Rc;

use ev_client::SessionInfo;
use gpui::{
    AnyElement, Context, ListOffset, ParentElement, SharedString, Styled, div, list, prelude::*, px,
};

use super::Root;
use super::empty::Facts;
use super::listing::{Entry, Keys, Slot, archived, entries, is_child, live_count, nest, newest};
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
        // a nested subagent shows under its parent, in the parent's project.
        let parent = all.iter().copied().find(|&p| is_child(entry, p));
        let project = keys.of(parent.unwrap_or(entry).1);
        // a machine's own list nests only under a parent on that machine.
        let local = parent.filter(|(m, _)| *m == machine).unwrap_or(entry);
        let local = Group {
            machine: Some(machine.to_string()),
            key: keys.of(local.1),
        };
        let project = Group::project(project);
        let closed = archived(parent.map_or(entry.1, |p| p.1));
        let parent = parent.map(|(m, s)| (m.to_string(), s.id.clone()));
        self.unfolded.extend(parent);
        if closed {
            self.archives.extend([
                Archive::Projects(None),
                Archive::Projects(Some(machine.to_string())),
                Archive::Sessions(project.clone()),
                Archive::Sessions(local.clone()),
            ]);
        }
        self.projects_folded = false;
        self.opened.insert(project);
        self.opened.insert(local);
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
        let (top, children) = nest(all);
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
            let (needing, running) = self.tally(&members);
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
            self.session_rows(&members, &children, archive, indent + INDENT, at, out);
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
        children: &[Entry],
        archive: Archive,
        indent: f32,
        at: &Located,
        out: &mut Vec<SideRow>,
    ) {
        let labels = self.workspace_labels(&archive, members, at);
        let live = || members.iter().copied().filter(|e| !archived(e.1));
        let mut live_count = 0;
        for entry in live() {
            live_count += 1;
            let row = self.session_tree(entry, children, indent, at, out);
            Self::set_workspace_label(row, entry, labels.as_deref(), out);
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
                let row = self.session_tree(entry, children, indent, at, out);
                Self::set_workspace_label(row, entry, labels.as_deref(), out);
            }
        }
    }

    /// A group's workspace labels, worked out once per listing: the rows
    /// are built on every frame, the labels change only with the listing.
    fn workspace_labels(
        &self,
        group: &Archive,
        members: &[Entry],
        at: &Located,
    ) -> Option<Rc<WorkspaceLabels>> {
        // most groups share one directory: no labels, nothing to keep.
        if let Some((_, first)) = members.first()
            && members.iter().all(|(_, s)| s.cwd == first.cwd)
        {
            return None;
        }
        let mut cache = self.workspace_labels.borrow_mut();
        if cache.0 != at.0 {
            *cache = (at.0.clone(), HashMap::new());
        }
        if let Some(labels) = cache.1.get(group) {
            return Some(labels.clone());
        }
        let labels: Rc<WorkspaceLabels> = Rc::new(
            super::listing::workspace_labels(members)
                .into_iter()
                .filter(|(_, label)| !label.is_empty())
                .map(|((_, id), label)| (id, SharedString::from(label)))
                .collect(),
        );
        cache.1.insert(group.clone(), labels.clone());
        Some(labels)
    }

    fn set_workspace_label(
        row: usize,
        entry: Entry,
        labels: Option<&WorkspaceLabels>,
        out: &mut [SideRow],
    ) {
        let Some(labels) = labels else {
            return;
        };
        let Some(label) = labels.get(entry.1.id.as_str()) else {
            return;
        };
        if let Some(SideRow {
            side: Side::Session { workspace, .. },
            ..
        }) = out.get_mut(row)
        {
            *workspace = label.clone();
        }
    }

    /// A session's row, followed by its subagents' rows when unfolded.
    pub(super) fn session_tree(
        &self,
        entry: Entry,
        children: &[Entry],
        indent: f32,
        at: &Located,
        out: &mut Vec<SideRow>,
    ) -> usize {
        let mine: Vec<Entry> = children
            .iter()
            .copied()
            .filter(|&c| is_child(c, entry))
            .collect();
        // only a session with subagents shows whether it is unfolded;
        // the set is small, and a lookup by key would copy both strings.
        let unfolded = !mine.is_empty()
            && self
                .unfolded
                .iter()
                .any(|(m, id)| m == entry.0 && *id == entry.1.id);
        self.drawn(attention::mark(entry.0, entry.1, Some(&self.seen)));
        let row = out.len();
        out.push(SideRow::new(
            indent,
            Side::Session {
                at: at.of(entry),
                workspace: SharedString::default(),
                kids: mine.len(),
                unfolded,
                parent_gone: false,
            },
        ));
        if unfolded {
            let gone = archived(entry.1);
            // subagents line up with the parent's title, past its status dot.
            for child in mine {
                self.drawn(attention::mark(child.0, child.1, Some(&self.seen)));
                out.push(SideRow::new(
                    indent + ROW_INSET + 14.,
                    Side::Session {
                        at: at.of(child),
                        workspace: SharedString::default(),
                        kids: 0,
                        unfolded: false,
                        parent_gone: gone,
                    },
                ));
            }
        }
        row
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

/// Where a row's text starts, past its padding.
const ROW_INSET: f32 = 8.;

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
}

impl SideRow {
    pub(super) fn new(indent: f32, side: Side) -> Self {
        Self { indent, side }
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
        workspace: SharedString,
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
/// A group's workspace labels by session id; ids are random enough not
/// to collide across machines.
pub(super) type WorkspaceLabels = HashMap<String, SharedString>;

/// The workspace labels of each group, for the listing at these addresses.
pub(super) type LabelCache = (
    Vec<std::ops::Range<*const SessionInfo>>,
    HashMap<Archive, Rc<WorkspaceLabels>>,
);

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
