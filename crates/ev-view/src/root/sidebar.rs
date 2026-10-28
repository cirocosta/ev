//! The sidebar's rows: the projects across machines and
//! the cluster of machines, laid out as plain values that its list draws
//! only while in view, in an order that background activity cannot change.

use std::collections::HashSet;
use std::fmt;
use std::hash::Hash;

use ev_client::SessionInfo;
use gpui::{AnyElement, Context, ListOffset, ParentElement, Styled, div, list, prelude::*, px};

use super::Root;
use super::ancestry::{Forest, top_level};
use super::empty::Facts;
use super::listing::{Entry, Slot, archived, live_count, newest, project_key};
use crate::attention::{self, Mark};
use crate::cards::drag_region;
use crate::crumbs::Reveal;
use crate::feed::MachineSessions;
use crate::theme;

impl Root {
    /// Redraws the dots as often as the moving ones drawn last ask, and
    /// not at all when none moves.
    pub(super) fn sync_breath(&mut self, cx: &mut Context<Self>) {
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

    /// Opens the project and the branches that hold a session, in both
    /// sections, so the sidebar shows it.
    pub(super) fn reveal(&mut self, machine: &str, id: &str) {
        let Ok(machines) = &self.machines else {
            return;
        };
        // the same order as the sidebar, so children attach to the same copy.
        let all = self
            .listed_at
            .borrow_mut()
            .orders
            .of(self.listing_changes, machines, true);
        let Some(&entry) = all.iter().find(|(m, s)| *m == machine && s.id == id) else {
            return;
        };
        // a machine's own list nests only under origins on that machine.
        let local: Vec<Entry> = all.iter().copied().filter(|(m, _)| *m == machine).collect();
        for (scope, owner) in [(&all, None), (&local, Some(machine.to_string()))] {
            // a nested conversation shows under its root, in the root's
            // project; the sidebar keeps the forests of these scopes.
            let forest = self.forests.borrow_mut().forest(
                owner.as_deref(),
                scope,
                &self.seen,
                self.listing_changes,
            );
            let (top, closed) = match forest.and_then(|forest| Some((forest.find(entry)?, forest)))
            {
                Some((i, forest)) => {
                    for p in forest.ancestors(i) {
                        let (m, s) = scope[p];
                        self.unfolded.insert((m.to_string(), s.id.clone()));
                    }
                    forest.top(i)
                }
                None => (entry, archived(entry.1)),
            };
            let group = Group {
                machine: owner.clone(),
                key: project_key(top.1).into_owned(),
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
        let built = self.side_inputs();
        let at = match self.side_built {
            // a place to scroll to is found as the rows are built.
            Some((inputs, frames)) if inputs == built && scroll_to.is_none() => {
                self.frames.set(frames);
                None
            }
            _ => {
                let (rows, at) = self.side_rows(scroll_to);
                self.splice_side(rows);
                self.side_built = Some((built, self.frames.get()));
                at
            }
        };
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
            .child(self.navigation_controls(cx))
            .child(list)
            .into_any_element()
    }

    /// A hash of everything [`Self::side_rows`] reads: the listing, by its
    /// changes and where its sessions live, and the reader's folds, which
    /// stay few, so hashing them each frame costs little.
    pub(super) fn side_inputs(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        // sets hash in no order: each member mixes alone, then they add.
        fn set<T: Hash>(set: impl ExactSizeIterator<Item = T>) -> u64 {
            let len = set.len() as u64;
            set.map(|x| {
                let mut h = rustc_hash::FxHasher::default();
                x.hash(&mut h);
                // spread the bits, so that sums of near hashes stay apart.
                h.finish()
                    .wrapping_mul(0x9e37_79b9_7f4a_7c15)
                    .rotate_left(29)
            })
            .fold(len, u64::wrapping_add)
        }
        let mut h = rustc_hash::FxHasher::default();
        self.listing_changes.hash(&mut h);
        self.seen.generation().hash(&mut h);
        match &self.machines {
            Ok(machines) => {
                for m in machines {
                    m.server.machine.hash(&mut h);
                    match &m.sessions {
                        Ok(s) => (s.as_ptr() as usize, s.len()).hash(&mut h),
                        Err(why) => why.hash(&mut h),
                    }
                    m.work_projects
                        .as_ref()
                        .map(|p| (p.as_ptr() as usize, p.len()))
                        .ok()
                        .hash(&mut h);
                }
            }
            Err(why) => why.hash(&mut h),
        }
        for s in &self.setups {
            (&s.id, &s.title, s.state).hash(&mut h);
        }
        (self.projects_folded, self.cluster_folded).hash(&mut h);
        set(self.opened.iter()).hash(&mut h);
        set(self.archives.iter()).hash(&mut h);
        set(self.unfolded.iter()).hash(&mut h);
        set(self.opened_machines.iter()).hash(&mut h);
        set(self
            .placements
            .projects
            .iter()
            .map(|(key, p)| (key, p.auto().map(|c| &c.machine))))
        .hash(&mut h);
        h.finish()
    }

    /// Replaces the listing, and hands back the sessions it listed, to
    /// free where it costs no frame. Rows address conversations by their
    /// place in it, so the conversation at the top is noted first, by
    /// identity; the earliest note stands until the rows are rebuilt.
    pub(super) fn replace_listing(
        &mut self,
        update: Result<Vec<MachineSessions>, String>,
    ) -> Vec<std::sync::Arc<Vec<ev_client::SessionInfo>>> {
        if self.side_anchor.is_none() {
            self.side_anchor = self.top_conversation();
        }
        let old = std::mem::replace(&mut self.machines, update);
        self.listing_changes += 1;
        if let Ok(machines) = &self.machines {
            // a machine no longer listed keeps no forest.
            self.forests
                .get_mut()
                .retain(|machine| machines.iter().any(|m| m.server.machine == machine));
        }
        self.prune_unfolded();
        old.into_iter()
            .flatten()
            .filter_map(|m| m.sessions.ok())
            .collect()
    }

    /// Forgets the unfolded branches of conversations a machine stopped
    /// listing; an unreachable machine's stay for when it is back.
    fn prune_unfolded(&mut self) {
        let Ok(machines) = &self.machines else {
            return;
        };
        if self.unfolded.is_empty() {
            return;
        }
        let listed: rustc_hash::FxHashSet<(&str, &str)> = machines
            .iter()
            .filter_map(|m| Some((m.server.machine.as_str(), m.sessions.as_deref().ok()?)))
            .flat_map(|(m, sessions)| sessions.iter().map(move |s| (m, s.id.as_str())))
            .collect();
        let known = |machine: &str| {
            machines
                .iter()
                .any(|m| m.server.machine == machine && m.sessions.is_ok())
        };
        self.unfolded
            .retain(|(m, id)| !known(m) || listed.contains(&(m.as_str(), id.as_str())));
    }

    fn top_conversation(&self) -> Option<SideAnchor> {
        let row = self
            .side
            .get(self.sidebar_list.logical_scroll_top().item_ix)?;
        let Side::Session { at: (mi, si), .. } = row.side else {
            return None;
        };
        let m = self.machines.as_ref().ok()?.get(mi)?;
        let s = m.sessions.as_deref().ok()?.get(si)?;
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
        // the rows are built again as the seen record moves too: sort a
        // listing once.
        let (recent, all) = self
            .listed_at
            .borrow_mut()
            .orders
            .both(self.listing_changes, machines);
        let needing = self.needing(&recent);
        // the empty pane draws after the sidebar and says the same.
        let facts = Facts {
            waiting: needing,
            start: self.start_of(&recent),
        };
        *self.facts.borrow_mut() = Some((self.side_inputs(), facts));
        let open = !self.projects_folded;
        out.push(SideRow::new(0., Side::Projects { open, needing }));
        let mut found = None;
        if !self.projects_folded {
            let find = match place {
                Some(Reveal::Project(key)) => Some(key.as_str()),
                _ => None,
            };
            found = self.group_rows(&all, None, find, &at, &mut out);
            out.push(SideRow::new(INDENT, Side::NewGeneral));
            out.push(SideRow::new(INDENT, Side::NewDirectory));
            out.push(SideRow::new(INDENT, Side::ManageProjects));
        }
        out.push(SideRow::new(0., Side::ArchiveLibrary));
        if place == Some(&Reveal::Cluster) {
            found = Some(out.len());
        }
        let open = !self.cluster_folded;
        out.push(SideRow::new(0., Side::Cluster { open }));
        if !self.cluster_folded {
            for mi in 0..machines.len() {
                self.machine_rows(mi, &all, &at, &mut out);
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
        machine: Option<&str>,
        find: Option<&str>,
        at: &Located,
        out: &mut Vec<SideRow>,
    ) -> Option<usize> {
        let indent = INDENT * if machine.is_some() { 2. } else { 1. };
        let list = Archive::Projects(machine.map(str::to_string));
        let shown = self.archives.contains(&list);
        let forest =
            self.forests
                .borrow_mut()
                .forest(machine, all, &self.seen, self.listing_changes);
        let forest = forest.map(|mut forest| {
            forest.unfold(&self.unfolded);
            forest
        });
        let top = top_level(forest.as_ref(), all);
        let mut found = None;
        let (groups, registered) = super::listing::configured_groups(
            &top,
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
            // a project counts the conversations its branches hold.
            let (live, (needing, running)) = match &forest {
                Some(forest) => (forest.live_count(&members), forest.tally(&members)),
                None => (live_count(&members), self.tally(&members)),
            };
            out.push(SideRow::new(
                indent,
                Side::Project {
                    group: group.clone(),
                    count: (live, needing),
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
                .map(|c| (c.machine.clone(), String::new()));
            let new = Side::New {
                group: group.clone(),
                at: if members.is_empty() || group.key == super::listing::GENERAL_KEY {
                    (usize::MAX, 0)
                } else {
                    at.of(newest(&members))
                },
                auto,
            };
            if self.project_receives(&group.key, machine) {
                out.push(SideRow::new(indent + INDENT, new));
            }
            let archive = Archive::Sessions(group);
            self.session_rows(&members, forest.as_ref(), archive, indent + INDENT, at, out);
        }
        found
    }

    /// A machine's row, then its sessions grouped by project when open.
    fn machine_rows(&self, mi: usize, all: &[Entry], at: &Located, out: &mut Vec<SideRow>) {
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
        self.group_rows(&mine, Some(machine), None, at, out);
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
        let live = || members.iter().copied().filter(|e| !archived(e.1));
        let mut live_count = 0;
        for entry in live() {
            live_count += 1;
            self.session_tree(entry, forest, indent, at, out);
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
                self.session_tree(entry, forest, indent, at, out);
            }
        }
    }

    /// A session's row, followed by the rows of the conversations it
    /// started while its branch is unfolded.
    pub(super) fn session_tree(
        &self,
        entry: Entry,
        forest: Option<&Forest>,
        indent: f32,
        at: &Located,
        out: &mut Vec<SideRow>,
    ) {
        let Some((forest, root)) = forest.and_then(|f| Some((f, f.find(entry)?))) else {
            self.drawn(attention::mark(entry.0, entry.1, Some(&self.seen)));
            out.push(SideRow::new(
                indent,
                Side::Session {
                    at: at.of(entry),
                    depth: 0,
                    descendants: 0,
                    unfolded: false,
                    hidden: Mark::Quiet,
                    parent_gone: false,
                },
            ));
            return;
        };
        forest.walk(root, |node| {
            self.drawn(node.mark.min(node.hidden));
            out.push(SideRow::new(
                indent,
                Side::Session {
                    at: at.of(node.entry),
                    depth: node.depth,
                    descendants: node.descendants,
                    unfolded: node.open,
                    hidden: node.hidden,
                    parent_gone: node.origin_gone,
                },
            ));
        });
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
/// sessions and setups.
pub(super) const ROW_HEIGHT: f32 = 32.;

/// The height of its quieter rows: section headers and the rows that
/// show archived or new things.
pub(super) const MINOR_ROW_HEIGHT: f32 = 28.;

/// How far a group's rows sit in from their header's text.
pub(super) const INDENT: f32 = 16.;

/// The conversation a reader had at the top of the sidebar, by machine and
/// id, and the depth of its row.
pub(super) struct SideAnchor {
    indent: u32,
    machine: String,
    id: String,
}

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
            | (Side::Cluster { .. }, Side::Cluster { .. }) => true,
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
    /// A conversation, `depth` levels into its branch. `hidden` is the
    /// most pressing mark its folded branch hides; `parent_gone` says a
    /// subagent of an archived session is archived with it.
    Session {
        at: At,
        depth: u8,
        descendants: usize,
        unfolded: bool,
        hidden: Mark,
        parent_gone: bool,
    },
    Machine(usize),
    MachineError(usize),
    ArchiveLibrary,
    /// Opens the page that edits the machines' project catalogs.
    ManageProjects,
    /// Opens the page that starts a session in any directory.
    NewDirectory,
    /// Starts a project-free session on the local or selected machine.
    NewGeneral,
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
        self.at(std::ptr::from_ref(s)).unwrap_or((usize::MAX, 0))
    }

    /// The place of the session at `at`, when a listing holds it.
    pub(super) fn at(&self, at: *const SessionInfo) -> Option<At> {
        self.0
            .iter()
            .enumerate()
            .find(|(_, range)| range.contains(&at))
            .map(|(mi, range)| {
                let offset = at as usize - range.start as usize;
                (mi, offset / std::mem::size_of::<SessionInfo>())
            })
    }
}

pub(super) fn locate(machines: &[MachineSessions]) -> Located {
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
            "id": id, "cwd": format!("/work/{id}"), "repo": repo, "project_id": repo,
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
                    key: format!("\0project:{key}"),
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
                    Some(machines[mi].sessions.as_deref().unwrap()[si].id.clone())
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
                    "project/p/\0project:host/alpha",
                    "new",
                    "old",
                    "project/p/\0project:host/beta",
                    "other",
                    "project/m/mac/\0project:host/alpha",
                    "new",
                    "old",
                    "project/m/mac/\0project:host/beta",
                    "other",
                ]
            );
            let sessions = root.machines.as_mut().unwrap()[0].sessions_mut().unwrap();
            sessions[0].updated = fixture::at(0);
            sessions[0].status = "running".into();
            sessions[0].title = "A renamed conversation".into();
            sessions.reverse();
            // as the listing that brings them does.
            root.listing_changes += 1;
            assert_eq!(order(root), before);
            let machines = root.machines.as_ref().unwrap();
            for row in root.side_rows(None).0 {
                if let Side::New {
                    group,
                    at: (mi, si),
                    ..
                } = row.side
                    && group.key == "\0project:host/alpha"
                {
                    assert_eq!(
                        machines[mi].sessions.as_deref().unwrap()[si].id,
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
                    ("\0project:host/alpha".to_string(), true),
                    ("\0project:host/beta".to_string(), false)
                ]
            );
            root.opened
                .insert(Group::project("\0project:host/alpha".into()));
            assert_eq!(marks(root)[0], ("\0project:host/alpha".to_string(), false));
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
                        (machines[mi].sessions.as_deref().unwrap()[si].id == "b").then_some(i)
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
                    .sessions_mut()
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
            machines[0].work_projects = Ok(vec![ev_client::WorkProject {
                id: "host/alpha".into(),
                name: "Alpha".into(),
                description: None,
                archived: false,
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
            assert_eq!(before[0], "project/p/\0project:host/alpha");
            root.machines.as_mut().unwrap()[0]
                .sessions_mut()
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
                    "project/p/\0project:host/alpha",
                    "alpha",
                    "project/p/\0project:host/beta",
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
                    "project/p/\0project:host/alpha",
                    "parent",
                    "newer-child",
                    "older-child",
                    "archived",
                ]
            );
            let sessions = root.machines.as_mut().unwrap()[0].sessions_mut().unwrap();
            sessions[1].updated = fixture::at(-1);
            sessions.reverse();
            // as the listing that brings them does.
            root.listing_changes += 1;
            assert_eq!(order(root), before);
            root.archives.remove(&Archive::Sessions(Group::project(
                "\0project:host/alpha".into(),
            )));
            assert!(!order(root)[..4].contains(&"archived".to_string()));
        });
    }
}
