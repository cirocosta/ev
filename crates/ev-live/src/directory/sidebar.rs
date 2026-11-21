//! The sidebar's view of the directory: the rows it shows, nested, each
//! parent limited to its first [`PREVIEW`] children with a "View more"
//! row, optionally filtered, published as a second tree beside the full
//! list.
//!
//! Contract: [`DirectorySnap::shown`](super::DirectorySnap) holds exactly
//! the rows the sidebar draws, in order. A session's row says how many
//! children it has; a parent with more than [`PREVIEW`] children shows
//! its first three, each with its own subtree, and then a
//! [`SidebarBody::More`] row, which reads "View more (N)" while the
//! parent is collapsed and "View less" once the application asked for
//! the rest with `Hub::expand_children`. A branch the reader folded
//! (`Hub::fold_children`) shows no child rows and no "View more" row; the
//! rows of the others stay as they were.
//!
//! What a row leaves out is not lost: each session row carries a
//! [`Hidden`] with the session and failure counts, the most pressing
//! [`Attention`] and the newest update time of the descendants its branch
//! does not show, from a fold or from the preview limit. The aggregate
//! is independent of what the reader has seen: a descendant has a parent,
//! so its result is never unread. Desk combines the aggregate with the
//! row's own mark in O(1), and shows failures as a separate branch cue.
//!
//! Each row carries the session at the top of its tree (`root`), which is
//! how the directory finds a tree in the rows without reading them: a
//! change to a session rebuilds only its tree, found by a search over
//! roots, and a tree that did not change keeps its nodes, so the changed
//! rows of two snapshots are few when few sessions changed.
//!
//! A [`Filter`] makes the rows the sessions that match, nested among
//! themselves: a session whose parent does not match nests under its
//! nearest matching ancestor, or is a root. A text or a project filter
//! shows every matching branch whole; a machine filter alone keeps the
//! preview limit. A filtered view is built whole, on the runtime, when
//! the filter changes and again after the directory changes, at most
//! every [`FILTERED_EVERY`].
//!
//! Hiding closed sessions is not a filtered view: the application always
//! asks for it, so it takes the incremental path of the unfiltered
//! view. A closed session and its descendants are left out of the tree
//! that is rebuilt for a change, a closed top session has no tree, and
//! the count of sessions shown is kept per tree.

use std::sync::Arc;
use std::time::Duration;

use rustc_hash::FxHashSet;

use super::{SessionKey, SessionStatus, Summary, TurnEnd};

/// How many children a parent shows before "View more".
pub const PREVIEW: u32 = 3;

/// The least time between two publishes of a filtered view that follows
/// the directory's changes.
pub const FILTERED_EVERY: Duration = Duration::from_millis(100);

/// What a branch asks of the reader, most pressing first. Failed turns
/// are counted separately; they are not actions for the reader to take.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Attention {
    /// An approval waits.
    Approval,
    /// A question waits.
    Question,
    /// A turn runs.
    Running,
    /// Idle, or closed.
    Quiet,
}

impl Attention {
    /// What `summary` asks by its state.
    pub fn of(summary: &Summary) -> Self {
        match summary.status {
            SessionStatus::Approval => Self::Approval,
            SessionStatus::Question => Self::Question,
            SessionStatus::Running => Self::Running,
            SessionStatus::Idle | SessionStatus::Closed => Self::Quiet,
        }
    }
}

/// What the descendants a row's branch does not show add up to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hidden {
    /// How many sessions the branch leaves out, at any depth.
    pub count: u32,
    /// How many hidden sessions are idle with a failed last turn.
    pub failed: u32,
    /// The most pressing of their [`Attention`]; `Quiet` for none.
    pub strongest: Attention,
    /// The newest `updated_ms` among them; 0 for none.
    pub newest_ms: i64,
}

impl Hidden {
    /// A branch that hides nothing.
    pub const NONE: Self = Self {
        count: 0,
        failed: 0,
        strongest: Attention::Quiet,
        newest_ms: 0,
    };

    pub(super) fn add(&mut self, summary: &Summary) {
        self.strongest = self.strongest.min(Attention::of(summary));
        if failed(summary) {
            self.failed += 1;
        }
        self.newest_ms = if self.count == 0 {
            summary.updated_ms
        } else {
            self.newest_ms.max(summary.updated_ms)
        };
        self.count += 1;
    }
}

impl Default for Hidden {
    fn default() -> Self {
        Self::NONE
    }
}

/// What a row of the sidebar is.
#[derive(Clone, Debug)]
pub enum SidebarBody {
    /// A session. `children` counts its direct children that the view
    /// holds, shown or not.
    Session {
        summary: Arc<Summary>,
        children: u32,
    },
    /// "View more (N)" or "View less" of the parent's children.
    More {
        parent: SessionKey,
        /// Children not shown while collapsed.
        hidden: u32,
        /// The children were all asked for: the row reads "View less".
        expanded: bool,
    },
}

fn failed(summary: &Summary) -> bool {
    summary.status == SessionStatus::Idle
        && summary
            .last_turn
            .as_ref()
            .is_some_and(|turn| turn.end == TurnEnd::Failed)
}

/// One row of the sidebar.
#[derive(Clone, Debug)]
pub struct SidebarRow {
    /// How deep the row nests in this view (a filter changes it).
    pub depth: u8,
    /// The session at the top of the row's tree, as the tree was built.
    /// It orders the trees and may be older than the row's own summary
    /// by fields that do not order sessions.
    pub(super) root: Arc<Summary>,
    /// What orders the root, kept here so that a search over rows does
    /// not read each root.
    rank: u8,
    updated_ms: i64,
    pub body: SidebarBody,
    /// The original branch root's project, including when it is filtered out.
    pub project: Option<Arc<str>>,
    /// The reader folded this session's children: none shows. Never set
    /// for a session with no children.
    pub folded: bool,
    /// What the branch below this row leaves out.
    pub hidden: Hidden,
    /// Membership is frozen while Desk holds the projection in place.
    hidden_keys: Option<Arc<[SessionKey]>>,
    /// Every session below this one that the view holds, shown or not:
    /// the number the old viewer's fold toggle carries.
    pub descendants: u32,
}

impl SidebarRow {
    fn new(depth: u8, root: Arc<Summary>, body: SidebarBody, project: Option<Arc<str>>) -> Self {
        Self {
            depth,
            rank: root.status.rank(),
            updated_ms: root.updated_ms,
            root,
            body,
            project,
            folded: false,
            hidden: Hidden::NONE,
            hidden_keys: None,
            descendants: 0,
        }
    }

    /// Failure count for this projection's hidden members using newer facts.
    /// A fresh projection could preview a different set of children.
    pub fn hidden_failures_in(&self, next: &super::DirectorySnap) -> u32 {
        self.hidden_keys
            .as_deref()
            .unwrap_or_default()
            .iter()
            .fold(0, |count, key| {
                count + u32::from(next.session(key).is_some_and(|s| failed(s)))
            })
    }

    /// How this row's tree sorts against the session `target` at the top
    /// of another: `sibling_order` of the two roots.
    pub(super) fn order_against(&self, target: &Summary) -> std::cmp::Ordering {
        self.rank
            .cmp(&target.status.rank())
            .then_with(|| target.updated_ms.cmp(&self.updated_ms))
            .then_with(|| self.root.key.cmp(&target.key))
    }

    /// Whether `other` is this very row: it never reads a text. This is
    /// the `same` for `Tree::diff`.
    pub fn same(&self, other: &Self) -> bool {
        self.depth == other.depth
            && self.folded == other.folded
            && self.hidden == other.hidden
            && self.descendants == other.descendants
            && self.project == other.project
            && Arc::ptr_eq(&self.root, &other.root)
            && match (&self.body, &other.body) {
                (
                    SidebarBody::Session { summary, children },
                    SidebarBody::Session {
                        summary: other_summary,
                        children: other_children,
                    },
                ) => Arc::ptr_eq(summary, other_summary) && children == other_children,
                (
                    SidebarBody::More {
                        parent,
                        hidden,
                        expanded,
                    },
                    SidebarBody::More {
                        parent: other_parent,
                        hidden: other_hidden,
                        expanded: other_expanded,
                    },
                ) => parent == other_parent && hidden == other_hidden && expanded == other_expanded,
                _ => false,
            }
    }

    /// The session of a `Session` row.
    pub fn session(&self) -> Option<&Arc<Summary>> {
        match &self.body {
            SidebarBody::Session { summary, .. } => Some(summary),
            SidebarBody::More { .. } => None,
        }
    }
}

/// Which project a filter keeps.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ProjectFilter {
    /// Every project.
    #[default]
    Any,
    /// Sessions with no project.
    Unassigned,
    /// The sessions of this project id.
    Id(Arc<str>),
}

/// What the sidebar's search box, machine menu and project menu ask for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Filter {
    /// Words typed in the search box: a session matches when every word
    /// appears, in any case, in its title, its machine's name, or its
    /// project's name.
    pub query: String,
    /// Keep the sessions of this machine.
    pub machine: Option<Arc<str>>,
    pub project: ProjectFilter,
    /// Leave out the sessions that are closed (archived) and, with them,
    /// the children they started: the old sidebar lists neither. A
    /// closed session leaves the rows whatever else the filter says.
    pub hide_closed: bool,
    /// The names of projects by id, which the application owns: the text
    /// query reads a session's project by name. Sorted by id so equal
    /// filters compare equal.
    pub project_names: Arc<[(Arc<str>, Arc<str>)]>,
}

impl Filter {
    /// Whether the filter keeps every session.
    pub fn is_empty(&self) -> bool {
        self.incremental() && !self.hide_closed
    }

    /// Whether the rows follow the sessions incrementally under this
    /// filter: it keeps every session but may hide the closed ones, which
    /// leaves nesting as the full list has it.
    pub(super) fn incremental(&self) -> bool {
        self.machine.is_none() && !self.opens_branches()
    }

    /// A text or a project filter shows every matching branch whole, as
    /// the sidebar does; a machine filter alone keeps the preview limit.
    pub(super) fn opens_branches(&self) -> bool {
        !self.query.trim().is_empty() || self.project != ProjectFilter::Any
    }

    fn project_name(&self, id: &str) -> &str {
        self.project_names
            .binary_search_by(|(key, _)| (**key).cmp(id))
            .map_or("", |at| &self.project_names[at].1)
    }

    /// The words of the query, lowercase.
    pub(super) fn words(&self) -> Vec<String> {
        self.query
            .split_whitespace()
            .map(str::to_lowercase)
            .collect()
    }

    /// Whether the machine menu names another machine than `summary`'s.
    pub(super) fn machine_excludes(&self, summary: &Summary) -> bool {
        self.machine
            .as_deref()
            .is_some_and(|machine| machine != &*summary.key.machine)
    }

    /// Whether the project menu names another project than `project`, the
    /// one its tree files under (the outermost listed parent's).
    pub(super) fn project_excludes(&self, project: Option<&str>) -> bool {
        match &self.project {
            ProjectFilter::Any => false,
            ProjectFilter::Unassigned => project.is_some(),
            ProjectFilter::Id(id) => project != Some(&**id),
        }
    }

    /// Whether some word of the query is in none of the title, the
    /// machine's name and the project's name.
    pub(super) fn query_excludes(
        &self,
        summary: &Summary,
        project: Option<&str>,
        words: &[String],
    ) -> bool {
        let name = project.map_or("", |id| self.project_name(id));
        !words.iter().all(|word| {
            contains(&summary.title, word)
                || contains(&summary.key.machine, word)
                || contains(name, word)
        })
    }

    /// Whether `summary` matches, given the project its tree files under
    /// (`project` is the outermost listed parent's).
    pub(super) fn matches(
        &self,
        summary: &Summary,
        project: Option<&str>,
        words: &[String],
    ) -> bool {
        !self.machine_excludes(summary)
            && !self.project_excludes(project)
            && !self.query_excludes(summary, project, words)
    }
}

/// Whether `hay` holds `word` (already lowercase) in any case. Ascii text
/// is compared in place; other text is lowercased, as the old viewer
/// matched.
fn contains(hay: &str, word: &str) -> bool {
    if hay.is_ascii() && word.is_ascii() {
        let (hay, word) = (hay.as_bytes(), word.as_bytes());
        return word.is_empty()
            || hay
                .windows(word.len())
                .any(|window| window.eq_ignore_ascii_case(word));
    }
    hay.to_lowercase().contains(word)
}

/// The row of a session at the top with no children.
fn leaf(summary: &Arc<Summary>) -> SidebarRow {
    SidebarRow::new(
        0,
        Arc::clone(summary),
        SidebarBody::Session {
            summary: Arc::clone(summary),
            children: 0,
        },
        summary.project.clone(),
    )
}

/// Finds the closed sessions in rows of path order, and what they
/// started, which the sidebar does not list.
#[derive(Default)]
struct Hider {
    /// Rows deeper than this belong to a closed session.
    below: Option<u8>,
}

impl Hider {
    /// Whether the sidebar leaves out `summary`, the next row.
    fn hides(&mut self, summary: &Summary) -> bool {
        if self.below.is_some_and(|depth| summary.depth > depth) {
            return true;
        }
        self.below = (summary.status == SessionStatus::Closed).then_some(summary.depth);
        self.below.is_some()
    }
}

/// One open parent while a tree is built.
struct Frame {
    /// The depth of the parent's own row.
    depth: u8,
    /// Where its row is in the output.
    at: usize,
    summary: Arc<Summary>,
    children: u32,
    /// The reader folded it: its children are all left out.
    folded: bool,
    /// What its branch leaves out so far.
    hidden: Hidden,
    hidden_keys: Vec<SessionKey>,
    /// The sessions of its shown children's branches, those children
    /// included.
    below: u32,
}

impl Frame {
    fn hide(&mut self, summary: &Summary) {
        self.hidden.add(summary);
        self.hidden_keys.push(summary.key.clone());
    }
}

/// Builds the rows of `items`, sessions in path order with the depth each
/// shows at, into `out`. `limit` applies the preview limit except to the
/// parents in `expanded`.
pub(super) struct Builder<'a> {
    pub out: &'a mut Vec<SidebarRow>,
    pub limit: bool,
    pub expanded: &'a FxHashSet<SessionKey>,
    /// The parents the reader folded.
    pub folded: &'a FxHashSet<SessionKey>,
    stack: Vec<Frame>,
    /// Rows deeper than this belong to a child that is not shown.
    skip_below: Option<u8>,
    root: Option<Arc<Summary>>,
}

impl<'a> Builder<'a> {
    pub fn new(
        out: &'a mut Vec<SidebarRow>,
        limit: bool,
        expanded: &'a FxHashSet<SessionKey>,
        folded: &'a FxHashSet<SessionKey>,
    ) -> Self {
        Self {
            out,
            limit,
            expanded,
            folded,
            stack: Vec::new(),
            skip_below: None,
            root: None,
        }
    }

    /// Closes the open parents that are at `depth` or deeper.
    fn close(&mut self, depth: u8) {
        while self.stack.last().is_some_and(|top| top.depth >= depth) {
            let Some(frame) = self.stack.pop() else { break };
            let Some(root) = self.root.clone() else { break };
            if let Some(SidebarRow {
                body: SidebarBody::Session { children, .. },
                hidden,
                hidden_keys,
                folded,
                descendants,
                ..
            }) = self.out.get_mut(frame.at)
            {
                *descendants = frame.hidden.count + frame.below;
                *children = frame.children;
                *hidden = frame.hidden;
                if !frame.hidden_keys.is_empty() {
                    *hidden_keys = Some(frame.hidden_keys.into());
                }
                // a session with no children has nothing to fold
                *folded = frame.folded && frame.children > 0;
            }
            if let Some(parent) = self.stack.last_mut() {
                parent.below += frame.hidden.count + frame.below + 1;
            }
            if self.limit && !frame.folded && frame.children > PREVIEW {
                let expanded = self.expanded.contains(&frame.summary.key);
                self.out.push(SidebarRow::new(
                    frame.depth.saturating_add(1),
                    root,
                    SidebarBody::More {
                        parent: frame.summary.key.clone(),
                        hidden: frame.children - PREVIEW,
                        expanded,
                    },
                    None,
                ));
            }
        }
    }

    /// Adds the next session, at `depth` in this view.
    pub fn push(&mut self, summary: &Arc<Summary>, depth: u8, project: Option<&Arc<str>>) {
        if let Some(below) = self.skip_below {
            if depth > below {
                // the open parent nearest to it leaves it out; a child
                // of a folded parent still counts as its child.
                if let Some(top) = self.stack.last_mut() {
                    top.hide(summary);
                    if depth == top.depth.saturating_add(1) {
                        top.children += 1;
                    }
                }
                return;
            }
            self.skip_below = None;
        }
        self.close(depth);
        if depth == 0 {
            self.root = Some(Arc::clone(summary));
        }
        let Some(root) = self.root.clone() else {
            return;
        };
        if let Some(parent) = self.stack.last_mut() {
            parent.children += 1;
            if self.limit
                && parent.children > PREVIEW
                && !self.expanded.contains(&parent.summary.key)
            {
                // the hidden child's own rows are all deeper than it.
                parent.hide(summary);
                self.skip_below = Some(depth);
                return;
            }
        }
        let folded = self.folded.contains(&summary.key);
        self.out.push(SidebarRow::new(
            depth,
            root,
            SidebarBody::Session {
                summary: Arc::clone(summary),
                children: 0,
            },
            project.cloned(),
        ));
        self.stack.push(Frame {
            depth,
            at: self.out.len() - 1,
            summary: Arc::clone(summary),
            children: 0,
            folded,
            hidden: Hidden::NONE,
            hidden_keys: Vec::new(),
            below: 0,
        });
        if folded {
            // every row below it is left out
            self.skip_below = Some(depth);
        }
    }

    /// Ends the tree: closes every open parent.
    pub fn finish(mut self) {
        self.close(0);
    }
}

/// The rows of the sessions `rows` (all of them, in path order) that
/// `filter` keeps, nested among themselves, and how many sessions it
/// kept.
pub(super) fn filtered(
    rows: impl Iterator<Item = Arc<Summary>>,
    filter: &Filter,
    expanded: &FxHashSet<SessionKey>,
    folded: &FxHashSet<SessionKey>,
) -> (Vec<SidebarRow>, u32) {
    let words = filter.words();
    let mut out = Vec::new();
    let mut kept = 0u32;
    {
        // a search opens every branch: a fold does not apply to it
        let none = FxHashSet::default();
        let opens_branches = filter.opens_branches();
        let folded = if opens_branches { &none } else { folded };
        let mut builder = Builder::new(&mut out, !opens_branches, expanded, folded);
        // (the session's own depth, how many kept sessions are above and
        // including it, whether it is gone with a closed session) for
        // each open ancestor.
        let mut chain: Vec<(u8, u8, bool)> = Vec::new();
        let mut project: Option<Arc<str>> = None;
        for summary in rows {
            while chain.last().is_some_and(|top| top.0 >= summary.depth) {
                chain.pop();
            }
            if summary.depth == 0 {
                project.clone_from(&summary.project);
            }
            let above = chain.last().map_or(0, |top| top.1);
            // a child of a closed session is archived with it
            let gone = filter.hide_closed
                && (summary.status == SessionStatus::Closed
                    || chain.last().is_some_and(|top| top.2));
            if !gone && filter.matches(&summary, project.as_deref(), &words) {
                builder.push(&summary, above, project.as_ref());
                kept += 1;
                chain.push((summary.depth, above.saturating_add(1), false));
            } else {
                chain.push((summary.depth, above, gone));
            }
        }
        builder.finish();
    }
    (out, kept)
}

impl super::Directory {
    /// Asks for all the children of `parent` (or for the preview again).
    /// The change shows in the next snapshot.
    pub fn expand_children(&mut self, parent: &SessionKey, expanded: bool) {
        let changed = if expanded {
            self.expanded.insert(parent.clone())
        } else {
            self.expanded.remove(parent)
        };
        if changed {
            self.branch_changed(parent);
        }
    }

    /// Folds the children of `parent` (`folded`) or shows them again:
    /// a folded parent's row has none below it and no "View more". A
    /// search or a project filter opens every branch and ignores folds.
    /// The change shows in the next snapshot.
    pub fn fold_children(&mut self, parent: &SessionKey, folded: bool) {
        let changed = if folded {
            self.folded.insert(parent.clone())
        } else {
            self.folded.remove(parent)
        };
        if changed {
            self.branch_changed(parent);
        }
    }

    fn branch_changed(&mut self, parent: &SessionKey) {
        if self.filter.opens_branches() {
            return;
        }
        match self.by_key.get(parent).map(|e| Arc::clone(&e.summary)) {
            Some(summary) => self.touch(&summary),
            None => self.view_all = true,
        }
    }

    /// Makes `filter` the one the sidebar's rows follow.
    pub fn set_filter(&mut self, filter: Filter) {
        if *self.filter == filter {
            return;
        }
        self.filter = Arc::new(filter);
        self.view_all = true;
    }

    /// Whether the rows follow a filter that makes each rebuild cost
    /// every session. Hiding closed sessions alone does not.
    pub fn filtering(&self) -> bool {
        !self.filter.incremental()
    }

    /// Brings the sidebar's rows up to date with the sessions.
    pub(super) fn sync_view(&mut self) {
        if self.filtering() {
            if self.view_all || !self.dirty.is_empty() {
                self.rebuild_filtered();
            }
            self.view_all = false;
            self.dirty.clear();
            return;
        }
        if self.view_all {
            self.rebuild_view();
            return;
        }
        if self.dirty.is_empty() {
            return;
        }
        let hide = self.filter.hide_closed;
        let dirty: Vec<SessionKey> = self.dirty.drain().collect();
        // leave every tree that changed, then join the new ones, so a
        // search never meets a tree it has no up-to-date order for. A
        // leaf at the top that stays where it sorts is one row set in
        // place, which is what most changes are.
        let mut leaving = Vec::with_capacity(dirty.len());
        for key in dirty {
            if !self.leave(&key) {
                leaving.push(key);
            }
        }
        for key in leaving {
            let Some(root) = self
                .by_key
                .get(&key)
                .map(|entry| Arc::clone(&entry.summary))
                .filter(|root| root.depth == 0)
            else {
                continue;
            };
            if hide && root.status == SessionStatus::Closed {
                // a closed top session has no tree.
                continue;
            }
            let mut out = Vec::new();
            let mut shown = 1;
            if self.children.contains_key(&key) {
                let Some(at) = self.find(&root) else {
                    // the rows and the map disagree: start over.
                    self.view_all = true;
                    return self.rebuild_view();
                };
                shown = 0;
                let mut builder = Builder::new(&mut out, true, &self.expanded, &self.folded);
                let mut hider = Hider::default();
                for (index, summary) in self.rows.range(at..self.rows.len()).enumerate() {
                    if index > 0 && summary.depth == 0 {
                        break;
                    }
                    if hide && hider.hides(summary) {
                        continue;
                    }
                    builder.push(summary, summary.depth, root.project.as_ref());
                    shown += 1;
                }
                builder.finish();
            } else {
                out.push(leaf(&root));
            }
            let to = self.view_lower_bound(&root);
            self.view.splice(to..to, out);
            self.view_roots.insert(key.clone(), root);
            if hide {
                self.kept += shown;
                self.kept_by_root.insert(key, shown);
            }
        }
    }

    /// Takes the tree of the top session `key` out of the view, unless
    /// it can be replaced where it is: a leaf before and after, between
    /// the rows it sat between. Returns whether it was replaced.
    fn leave(&mut self, key: &SessionKey) -> bool {
        let Some(old) = self.view_roots.remove(key) else {
            return false;
        };
        let hide = self.filter.hide_closed;
        let shown = self.kept_by_root.remove(key);
        if let Some(shown) = shown {
            self.kept = self.kept.saturating_sub(shown);
        }
        let at = self.view_lower_bound(&old);
        // the tree's rows and the rows on its two sides.
        let from = at.saturating_sub(1);
        let mut around = self.view.range(from..at + 3);
        let prev = if at == 0 { None } else { around.next() };
        let own = around.next();
        let second = around.next();
        let next = if own.is_some() { second } else { None };
        let alone = next.is_none_or(|row| row.root.key != old.key);
        let replace = (alone && !self.children.contains_key(key))
            .then(|| {
                self.by_key
                    .get(key)
                    .map(|entry| Arc::clone(&entry.summary))
                    .filter(|new| new.depth == 0)
                    .filter(|new| !(hide && new.status == SessionStatus::Closed))
                    .filter(|new| {
                        prev.is_none_or(|row| row.order_against(new).is_lt())
                            && next.is_none_or(|row| row.order_against(new).is_gt())
                    })
            })
            .flatten();
        if let Some(new) = replace {
            self.view.set(at, leaf(&new));
            self.view_roots.insert(key.clone(), new);
            if hide {
                self.kept += 1;
                self.kept_by_root.insert(key.clone(), 1);
            }
            return true;
        }
        let len = if alone {
            1
        } else {
            self.view
                .range(at..self.view.len())
                .take_while(|row| row.root.key == old.key)
                .count()
        };
        self.view.splice(at..at + len, std::iter::empty());
        false
    }

    /// The first row of `view` whose tree does not sort before `target`.
    fn view_lower_bound(&self, target: &Summary) -> usize {
        self.view
            .partition_point(|row| row.order_against(target).is_lt())
    }

    /// Builds the unfiltered rows whole, without the closed sessions
    /// when the filter hides them.
    fn rebuild_view(&mut self) {
        self.view_all = false;
        self.dirty.clear();
        self.view_roots.clear();
        self.kept_by_root.clear();
        let hide = self.filter.hide_closed;
        let mut out = Vec::with_capacity(self.rows.len());
        // each tree's top session with how many sessions it shows.
        let mut trees: Vec<(SessionKey, u32)> = Vec::new();
        {
            let mut builder = Builder::new(&mut out, true, &self.expanded, &self.folded);
            let mut hider = Hider::default();
            let mut project = None;
            for summary in &self.rows {
                if summary.depth == 0 {
                    project = summary.project.as_ref();
                }
                if hide {
                    if hider.hides(summary) {
                        continue;
                    }
                    if summary.depth == 0 {
                        trees.push((summary.key.clone(), 0));
                    }
                    if let Some(tree) = trees.last_mut() {
                        tree.1 += 1;
                    }
                }
                builder.push(summary, summary.depth, project);
            }
            builder.finish();
        }
        for row in &out {
            if row.depth == 0
                && let SidebarBody::Session { summary, .. } = &row.body
            {
                self.view_roots
                    .insert(summary.key.clone(), Arc::clone(summary));
            }
        }
        self.kept = if hide {
            trees.iter().map(|(_, shown)| shown).sum()
        } else {
            u32::try_from(self.by_key.len()).unwrap_or(u32::MAX)
        };
        self.kept_by_root.extend(trees);
        self.view = out.into_iter().collect();
    }

    /// Builds the rows of what the filter keeps, whole.
    fn rebuild_filtered(&mut self) {
        self.view_roots.clear();
        self.kept_by_root.clear();
        let (out, kept) = filtered(
            self.rows.iter().cloned(),
            &self.filter,
            &self.expanded,
            &self.folded,
        );
        self.kept = kept;
        self.view = out.into_iter().collect();
    }
}
