//! The sidebar's rows: the projects across machines and
//! the cluster of machines, laid out as plain values that its list draws
//! only while in view, in an order that background activity cannot change.

use std::collections::HashSet;
use std::fmt;
use std::hash::Hash;

use ev_client::SessionInfo;
use gpui::{AnyElement, Context, ListOffset, ParentElement, Styled, div, list, prelude::*, px};

use super::Root;
use super::ancestry::Forest;
use super::listing::{Entry, project_key};
use crate::attention::Mark;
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

    /// A provenance crumb selects the corresponding feed scope.
    pub(super) fn reveal_place(&mut self, place: Reveal, cx: &mut Context<Self>) {
        let filters = self.activity.get_mut();
        filters.query.clear();
        filters.machine = None;
        filters.project = match &place {
            Reveal::Project(key) => Some(key.clone()),
            Reveal::Cluster => None,
        };
        self.side_built = None;
        self.scroll_to = Some(place);
        cx.notify();
    }

    /// Opening a hidden session clears only the scopes that would exclude it.
    pub(super) fn reveal(&mut self, machine: &str, id: &str) {
        let Ok(machines) = &self.machines else {
            return;
        };
        let all = self
            .listed_at
            .borrow_mut()
            .orders
            .of(self.listing_changes, machines, true);
        let Some(&entry) = all.iter().find(|(m, s)| *m == machine && s.id == id) else {
            return;
        };
        let label = self.project_label(&project_key(entry.1));
        let filters = self.activity.get_mut();
        if filters
            .machine
            .as_deref()
            .is_some_and(|selected| selected != machine)
        {
            filters.machine = None;
        }
        if filters
            .project
            .as_deref()
            .is_some_and(|selected| selected != project_key(entry.1))
        {
            filters.project = None;
        }
        if !filters.matches(entry, &label) {
            filters.query.clear();
        }
        if let Some(forest) =
            self.forests
                .borrow_mut()
                .forest(None, &all, &self.seen, self.listing_changes)
            && let Some(i) = forest.find(entry)
        {
            if let Some(top) = forest.ancestors(i).last() {
                let (machine, session) = all[top];
                self.expanded_children
                    .insert((machine.to_string(), session.id.clone()));
            }
            for parent in forest.ancestors(i) {
                let (machine, session) = all[parent];
                self.unfolded
                    .insert((machine.to_string(), session.id.clone()));
            }
        }
    }

    pub(super) fn sidebar(
        &mut self,
        scroll_to: Option<&Reveal>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let inline_navigation = crate::layout::Panes::sidebar_width(cx) >= 272.;
        let bar = drag_region("sidebar-bar")
            .h(px(theme::BAR))
            .flex_none()
            .flex()
            .items_center()
            .when(inline_navigation, |bar| {
                bar.child(div().pl(px(80.)).child(self.navigation_controls(cx)))
            });
        let built = self.side_inputs();
        let at = match self.side_built {
            // a place to scroll to is found as the rows are built.
            Some((inputs, frames)) if inputs == built && scroll_to.is_none() => {
                self.frames.set(frames);
                None
            }
            _ => {
                self.sync_session_filters(cx);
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
            .debug_selector(|| "session-list".into())
            .track_focus(&self.sidebar_focus)
            .tab_index(0)
            .on_hover(cx.listener(|root, on: &bool, _, cx| root.hold_session_order(*on, cx)))
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|root, _, window, _| {
                    if !window.default_prevented() {
                        window.focus(&root.sidebar_focus);
                    }
                }),
            )
            .on_key_down(cx.listener(Self::session_list_key))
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
            // narrow sidebars leave too little title-bar space between native controls and toggles.
            .when(!inline_navigation, |sidebar| {
                sidebar.child(self.navigation_controls(cx).px_4().py_2())
            })
            .child(self.session_filters.clone())
            .child(list)
            .child(self.archive_footer(cx))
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
        let activity = self.activity.borrow();
        (
            &activity.query,
            &activity.machine,
            &activity.project,
            activity.held,
        )
            .hash(&mut h);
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
        set(self.unfolded.iter()).hash(&mut h);
        set(self.expanded_children.iter()).hash(&mut h);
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
        if self.unfolded.is_empty() && self.expanded_children.is_empty() {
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
        self.expanded_children
            .retain(|(m, id)| !known(m) || listed.contains(&(m.as_str(), id.as_str())));
    }

    pub(super) fn top_conversation(&self) -> Option<SideAnchor> {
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
    pub(super) fn splice_side(&mut self, rows: Vec<SideRow>) {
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

    /// One session feed; provenance shapes branches, not duplicate sections.
    pub(super) fn side_rows(&self, place: Option<&Reveal>) -> (Vec<SideRow>, Option<usize>) {
        self.session_list_rows(place)
    }

    /// A session's row, followed by the rows of the conversations it
    /// started while its branch is unfolded.
    pub(super) fn session_tree(
        entry: Entry,
        forest: Option<&Forest>,
        indent: f32,
        at: &Located,
        out: &mut Vec<SideRow>,
    ) {
        let Some((forest, root)) = forest.and_then(|f| Some((f, f.find(entry)?))) else {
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

    /// Bound an open tree without changing its branch folds or listing order.
    pub(super) fn limit_children(
        &self,
        root: Entry,
        machines: &[MachineSessions],
        start: usize,
        rows: &mut Vec<SideRow>,
    ) {
        const PREVIEW: usize = 3;
        let count = rows.len() - start - 1;
        if count <= PREVIEW {
            return;
        }
        let key = (root.0.to_owned(), root.1.id.clone());
        let expanded = self.expanded_children.contains(&key);
        if !expanded {
            let mut hidden = Mark::Quiet;
            for row in &rows[start + 1 + PREVIEW..] {
                if let Side::Session {
                    at: (mi, si),
                    hidden: folded,
                    ..
                } = row.side
                {
                    let session = &machines[mi].sessions.as_ref().expect("listed session")[si];
                    hidden = hidden.min(folded).min(crate::attention::mark(
                        &machines[mi].server.machine,
                        session,
                        Some(&self.seen),
                    ));
                }
            }
            if let Side::Session { hidden: mark, .. } = &mut rows[start].side {
                *mark = (*mark).min(hidden);
            }
            rows.truncate(start + 1 + PREVIEW);
        }
        let Side::Session { at, .. } = rows[start].side else {
            return;
        };
        rows.push(SideRow::new(
            0.,
            Side::ChildrenMore {
                at,
                remaining: count - PREVIEW,
                expanded,
            },
        ));
    }

    /// Draws the sidebar for its own cached view.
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
        // ancestry depth and identity define the reader's place.
        if self.indent.to_bits() != other.indent.to_bits() {
            return false;
        }
        match (&self.side, &other.side) {
            // within one feed, an address names one conversation.
            (Side::Session { at: a, .. }, Side::Session { at: b, .. })
            | (Side::ChildrenMore { at: a, .. }, Side::ChildrenMore { at: b, .. }) => a == b,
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
    ChildrenMore {
        at: At,
        remaining: usize,
        expanded: bool,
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
}

/// A project association target, optionally restricted to one machine.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct Group {
    pub(super) machine: Option<String>,
    pub(super) key: String,
}

#[cfg(test)]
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

/// A listed session by the index of its machine and its index there.
pub(super) type At = (usize, usize);

/// Where each listed session is: the address range of each machine's
/// listing, so a session's place follows from its address.
pub(super) struct Located(Vec<(String, std::ops::Range<*const SessionInfo>)>);

impl Located {
    pub(super) fn of(&self, (machine, session): Entry) -> At {
        let address = std::ptr::from_ref(session);
        self.0
            .iter()
            .enumerate()
            .find(|(_, (name, range))| name == machine && range.contains(&address))
            .map_or((usize::MAX, 0), |(mi, (_, range))| {
                let offset = address as usize - range.start as usize;
                (mi, offset / std::mem::size_of::<SessionInfo>())
            })
    }
}

pub(super) fn locate(machines: &[MachineSessions]) -> Located {
    Located(
        machines
            .iter()
            .map(|machine| {
                (
                    machine.server.machine.clone(),
                    machine
                        .sessions
                        .as_ref()
                        .map_or(std::ptr::null()..std::ptr::null(), |sessions| {
                            sessions.as_ptr_range()
                        }),
                )
            })
            .collect(),
    )
}

pub(super) fn toggle<T: Eq + Hash>(set: &mut HashSet<T>, key: T) {
    if !set.remove(&key) {
        set.insert(key);
    }
}
