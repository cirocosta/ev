//! The sidebar's view of the directory: one row for each session at the
//! top of a tree, optionally filtered, published as a second tree beside
//! the full list.
//!
//! Contract: [`DirectorySnap::shown`](super::DirectorySnap) holds exactly
//! the rows the sidebar draws, in sibling order. A session another one
//! started never has a row: the reader reaches it from the conversation
//! that started it. Neither does the machine's assistant, which has its
//! own place, nor a closed session while the filter hides closed ones.
//!
//! What a session started is not lost: its row carries a [`Descendants`]
//! with the session and failure counts, the most pressing [`Attention`]
//! and the newest update time of everything below it that is not closed.
//! The aggregate is independent of what the reader has seen: a descendant
//! has a parent, so its result is never unread. Desk combines the
//! aggregate with the row's own mark in O(1).
//!
//! A row depends only on its own tree and the [`Filter`], so a change to
//! a session rebuilds only its tree's row, filtered or not. Only a new
//! filter builds every row again.
//!
//! A machine or project filter looks at the top session. A text filter
//! keeps a top session when it, or any session below it, matches.

use std::sync::Arc;

use super::{SessionKey, SessionStatus, Summary, TurnEnd, sibling_order};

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

/// What the sessions below a row's session add up to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Descendants {
    /// How many sessions it started, at any depth.
    pub count: u32,
    /// How many of them are idle with a failed last turn.
    pub failed: u32,
    /// The most pressing of their [`Attention`]; `Quiet` for none.
    pub strongest: Attention,
    /// The newest `updated_ms` among them; 0 for none.
    pub newest_ms: i64,
}

impl Descendants {
    /// A session that started nothing.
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

impl Default for Descendants {
    fn default() -> Self {
        Self::NONE
    }
}

fn failed(summary: &Summary) -> bool {
    summary.status == SessionStatus::Idle
        && summary
            .last_turn
            .as_ref()
            .is_some_and(|turn| turn.end == TurnEnd::Failed)
}

/// One row of the sidebar: a session at the top of its tree.
#[derive(Clone, Debug)]
pub struct SidebarRow {
    pub summary: Arc<Summary>,
    /// What the sessions below it add up to.
    pub descendants: Descendants,
}

impl SidebarRow {
    /// How this row sorts against the session `target` at the top of
    /// another tree.
    pub(super) fn order_against(&self, target: &Summary) -> std::cmp::Ordering {
        sibling_order(&self.summary, target)
    }

    /// Whether `other` is this very row: it never reads a text. This is
    /// the `same` for `Tree::diff`.
    pub fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.summary, &other.summary) && self.descendants == other.descendants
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

/// Which organization labels the sidebar keeps.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum LabelFilter {
    #[default]
    Any,
    Unlabeled,
    Id(Arc<str>),
}

/// What the sidebar's search box, machine menu and project menu ask for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Filter {
    /// Words typed in the search box: a session matches when every word
    /// appears, in any case, in its title, its machine's name, or its
    /// project's name. A row stays when its session, or one below it,
    /// matches.
    pub query: String,
    /// Keep the sessions of this machine.
    pub machine: Option<Arc<str>>,
    pub project: ProjectFilter,
    pub label: LabelFilter,
    /// Leave out the sessions that are closed (archived) and, with them,
    /// what they started: neither counts below a row. A closed session
    /// leaves the rows whatever else the filter says.
    pub hide_closed: bool,
    /// The names of projects by id, which the application owns: the text
    /// query reads a session's project by name. Sorted by id so equal
    /// filters compare equal.
    pub project_names: Arc<[(Arc<str>, Arc<str>)]>,
}

impl Filter {
    /// Whether the reader narrowed the list: hiding closed sessions,
    /// which the application always asks for, is not that.
    pub fn narrows(&self) -> bool {
        self.machine.is_some()
            || self.project != ProjectFilter::Any
            || self.label != LabelFilter::Any
            || !self.query.trim().is_empty()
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

    pub(super) fn label_excludes(&self, summary: &Summary) -> bool {
        let labels = summary
            .extra
            .as_ref()
            .and_then(|extra| extra.organization_labels.as_deref());
        match &self.label {
            LabelFilter::Any => false,
            LabelFilter::Unlabeled => !labels.is_some_and(<[_]>::is_empty),
            LabelFilter::Id(id) => {
                !labels.is_some_and(|labels| labels.iter().any(|label| label.id == **id))
            }
        }
    }

    /// Whether the project menu names another project than `project`, the
    /// one its tree files under (the top session's).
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

/// Finds the closed sessions in rows of path order, and what they
/// started, which count for nothing while closed sessions are hidden.
#[derive(Default)]
pub(super) struct Hider {
    /// Rows deeper than this belong to a closed session.
    below: Option<u8>,
}

impl Hider {
    /// Whether the sidebar leaves out `summary`, the next row.
    pub(super) fn hides(&mut self, summary: &Summary) -> bool {
        if self.below.is_some_and(|depth| summary.depth > depth) {
            return true;
        }
        self.below = (summary.status == SessionStatus::Closed).then_some(summary.depth);
        self.below.is_some()
    }
}

/// The row of one tree while its sessions are read in path order.
struct Branch<'a> {
    filter: &'a Filter,
    words: &'a [String],
    row: SidebarRow,
    matched: bool,
    hider: Hider,
}

impl<'a> Branch<'a> {
    /// Starts the row of the top session `top`; `None` when no session
    /// below it could put it in the rows.
    fn new(filter: &'a Filter, words: &'a [String], top: &Arc<Summary>) -> Option<Self> {
        let project = top.project.as_deref();
        if top.is_assistant()
            || (filter.hide_closed && top.status == SessionStatus::Closed)
            || filter.machine_excludes(top)
            || filter.project_excludes(project)
            || filter.label_excludes(top)
        {
            return None;
        }
        Some(Self {
            filter,
            words,
            matched: !filter.query_excludes(top, project, words),
            row: SidebarRow {
                summary: Arc::clone(top),
                descendants: Descendants::NONE,
            },
            hider: Hider::default(),
        })
    }

    /// Adds the next session below the top one.
    fn add(&mut self, summary: &Summary) {
        if self.filter.hide_closed && self.hider.hides(summary) {
            return;
        }
        self.row.descendants.add(summary);
        if !self.matched {
            let project = self.row.summary.project.as_deref();
            self.matched = !self.filter.query_excludes(summary, project, self.words);
        }
    }

    fn finish(self) -> Option<SidebarRow> {
        self.matched.then_some(self.row)
    }
}

/// The rows of the sessions `rows` (all of them, in path order) that
/// `filter` keeps.
fn build<'a>(rows: impl Iterator<Item = &'a Arc<Summary>>, filter: &Filter) -> Vec<SidebarRow> {
    let words = filter.words();
    let mut out = Vec::new();
    let mut tree: Option<Branch> = None;
    for summary in rows {
        if summary.depth == 0 {
            out.extend(tree.take().and_then(Branch::finish));
            tree = Branch::new(filter, &words, summary);
        } else if let Some(tree) = &mut tree {
            tree.add(summary);
        }
    }
    out.extend(tree.and_then(Branch::finish));
    out
}

impl super::Directory {
    /// Makes `filter` the one the sidebar's rows follow.
    pub fn set_filter(&mut self, filter: Filter) {
        if *self.filter == filter {
            return;
        }
        self.filter = Arc::new(filter);
        self.view_all = true;
    }

    /// Brings the sidebar's rows up to date with the sessions.
    pub(super) fn sync_view(&mut self) {
        if self.view_all {
            self.rebuild_view();
            return;
        }
        if self.dirty.is_empty() {
            return;
        }
        let filter = Arc::clone(&self.filter);
        let words = filter.words();
        let dirty: Vec<SessionKey> = self.dirty.drain().collect();
        for key in dirty {
            let top = self
                .by_key
                .get(&key)
                .map(|entry| Arc::clone(&entry.summary))
                .filter(|top| top.depth == 0);
            let mut tree = top
                .as_ref()
                .and_then(|top| Branch::new(&filter, &words, top));
            if let (Some(tree), Some(top)) = (&mut tree, &top)
                && self.children.contains_key(&key)
            {
                let Some(at) = self.find(top) else {
                    // the rows and the map disagree: start over.
                    return self.rebuild_view();
                };
                for summary in self
                    .rows
                    .range(at + 1..self.rows.len())
                    .take_while(|summary| summary.depth > 0)
                {
                    tree.add(summary);
                }
            }
            self.replace_row(&key, tree.and_then(Branch::finish));
        }
    }

    /// Puts `row` in the place of the row of the top session `key`: where
    /// it is while it sorts there, which is what most changes are.
    fn replace_row(&mut self, key: &SessionKey, row: Option<SidebarRow>) {
        if let Some(old) = self.view_roots.remove(key) {
            let at = self.view_lower_bound(&old);
            let fits = row.as_ref().is_some_and(|row| {
                let after = at
                    .checked_sub(1)
                    .and_then(|before| self.view.get(before))
                    .is_none_or(|before| before.order_against(&row.summary).is_lt());
                after
                    && self
                        .view
                        .get(at + 1)
                        .is_none_or(|next| next.order_against(&row.summary).is_gt())
            });
            if fits && let Some(row) = row {
                self.view_roots
                    .insert(key.clone(), Arc::clone(&row.summary));
                self.view.set(at, row);
                return;
            }
            self.view.splice(at..at + 1, std::iter::empty());
        }
        if let Some(row) = row {
            let to = self.view_lower_bound(&row.summary);
            self.view_roots
                .insert(key.clone(), Arc::clone(&row.summary));
            self.view.splice(to..to, [row]);
        }
    }

    /// The first row of `view` that does not sort before `target`.
    fn view_lower_bound(&self, target: &Summary) -> usize {
        self.view
            .partition_point(|row| row.order_against(target).is_lt())
    }

    /// Builds the rows whole.
    fn rebuild_view(&mut self) {
        self.view_all = false;
        self.dirty.clear();
        let out = build(self.rows.iter(), &self.filter);
        self.view_roots.clear();
        self.view_roots.extend(
            out.iter()
                .map(|row| (row.summary.key.clone(), Arc::clone(&row.summary))),
        );
        self.view = out.into_iter().collect();
    }
}
