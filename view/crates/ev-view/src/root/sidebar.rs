//! The sidebar's rows: the projects across machines, the routines, and
//! the cluster of machines, laid out as plain values that its list draws
//! only while in view, and kept in place while the pointer is over it.

use std::collections::HashSet;
use std::fmt;
use std::hash::Hash;

use ev_client::SessionInfo;
use gpui::{AnyElement, Context, ListOffset, ParentElement, Styled, div, list, prelude::*, px};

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

    /// Freezes the sidebar's order while the pointer is over it, and lets
    /// it catch up when the pointer leaves.
    fn hold_order(&mut self, hovered: bool) {
        self.frozen = None;
        let Ok(machines) = &self.machines else {
            return;
        };
        if hovered {
            let ranks = entries(machines)
                .iter()
                .enumerate()
                .map(|(i, (m, s))| ((m.to_string(), s.id.clone()), i))
                .collect();
            self.frozen = Some(ranks);
        }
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
            .on_hover(cx.listener(|root, hovered: &bool, _, cx| {
                root.hold_order(*hovered);
                cx.notify();
            }))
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

    /// Has the list measure only the rows that changed. A reader whose
    /// top row stays keeps it in place, wherever it moved.
    fn splice_side(&mut self, rows: Vec<SideRow>) {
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
                .and_then(|row| new.iter().position(|r| r == row))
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
        if let Some(notice) = &self.notice {
            out.push(SideRow::new(0., Side::Notice(notice.clone())));
        }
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
        if let Some(frozen) = &self.frozen {
            // sessions new since the pointer came keep their place at the
            // top; the rest keep the order the reader saw.
            all.sort_by_key(|(m, s)| {
                frozen
                    .get(&(m.to_string(), s.id.clone()))
                    .map_or(0, |i| i + 1)
            });
        }
        let keys = Keys::new(&all);
        let needing = self.needing(&all);
        // the empty pane draws after the sidebar and says the same.
        *self.facts.borrow_mut() = Some(Facts {
            waiting: needing,
            start: self.start_of(&all, &keys),
        });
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
            for (mi, m) in machines.iter().enumerate() {
                self.machine_rows(mi, m, &keys, &at, &mut out);
            }
        }
        (out, found)
    }

    /// The projects of `all`, across machines or on `machine`, most
    /// recently updated first, each a header that folds its sessions,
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
            out.push(SideRow::new(
                indent,
                Side::Project {
                    group: group.clone(),
                    count: (live_count(&members), self.needing(&members)),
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
                at: if members.is_empty() {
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
        m: &MachineSessions,
        keys: &Keys,
        at: &Located,
        out: &mut Vec<SideRow>,
    ) {
        out.push(SideRow::new(INDENT, Side::Machine(mi)));
        if !self.opened_machines.contains(&m.server.machine) {
            return;
        }
        let Ok(sessions) = &m.sessions else {
            out.push(SideRow::new(2. * INDENT, Side::MachineError(mi)));
            return;
        };
        let machine = m.server.machine.as_str();
        let mine: Vec<Entry> = sessions.iter().map(|s| (machine, s)).collect();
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
        let live = || members.iter().copied().filter(|e| !archived(e.1));
        let mut live_count = 0;
        for entry in live() {
            live_count += 1;
            self.session_tree(entry, children, indent, at, out);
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
                self.session_tree(entry, children, indent, at, out);
            }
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
    ) {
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
        out.push(SideRow::new(
            indent,
            Side::Session {
                at: at.of(entry),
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
                        kids: 0,
                        unfolded: false,
                        parent_gone: gone,
                    },
                ));
            }
        }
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
#[derive(Debug, Clone, PartialEq)]
pub(super) struct SideRow {
    pub(super) indent: f32,
    pub(super) side: Side,
}

impl SideRow {
    pub(super) fn new(indent: f32, side: Side) -> Self {
        Self { indent, side }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum Side {
    Notice(String),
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
    /// Opens the page that edits the machines' project catalogs.
    ManageProjects,
    /// Opens the page that starts a session in any directory.
    NewDirectory,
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
