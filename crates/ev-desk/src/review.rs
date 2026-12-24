//! Repository review owns its refs and reading position independently of the conversation.

use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
    time::Duration,
};

use ev_host::Time;
use ev_live::{RequestError, SessionKey, github_pulls::Scope};
use ev_protocol::git_review::{
    Answer, ChangeGroup, Commit, File, GitHubRepository, HistoryScope, Operation, Query,
    Repository, Trees, WorktreeFile,
};
use ev_ui::{Context, Id, PaintCx, TextFieldState, Ui};

use crate::{
    app::Desk,
    feed::copy::FeedClipboard,
    panes::{PaneId, Resource},
    views::Body,
    wiring::{Mail, PullsAnswer},
};

mod act;
mod body;
mod diff;
pub(crate) mod gallery;
mod graph;
mod page;
mod pinned;
pub(crate) mod pull;
pub(crate) mod pulls;
mod repository_picker;
#[cfg(feature = "perf")]
pub(crate) mod stack_perf;
pub(crate) mod summary;

use repository_picker::{Focus as PickerFocus, RepositoryPicker};

/// How often a visible worktree roster is polled when it is small enough to
/// revalidate cheaply, and when it is not. The full request rescans the whole
/// worktree, so a large roster polls less often; passive discovery and the
/// visible patch rotation that rides on unchanged answers wait the same gap.
const WORKTREE_IDLE: Duration = Duration::from_secs(3);
const WORKTREE_IDLE_LARGE: Duration = Duration::from_secs(20);
/// Total rows on both sides at which a roster takes the large gap.
const WORKTREE_LARGE_ROWS: usize = 512;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Mode {
    #[default]
    History,
    Pulls,
}

/// What the reader picked in History.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Pick {
    /// nothing yet: uncommitted work when there is some, else a commit
    #[default]
    Auto,
    Side(WorktreeSide),
    Commit,
}

#[derive(Default)]
struct History {
    commits: Vec<body::PreparedCommit>,
    next: Option<usize>,
    loaded: bool,
    selected: usize,
    pick: Pick,
    /// The branch moved: its commits read again so far. They take the
    /// others' place once they are as many and have the selected one, so
    /// the reader keeps theirs.
    reread: Option<Vec<body::PreparedCommit>>,
}

impl History {
    fn append(&mut self, commits: Vec<body::PreparedCommit>, next: Option<usize>) {
        self.commits.extend(commits);
        self.next = next;
        self.loaded = true;
    }

    /// Takes in the page asked for, and returns how many commits it put
    /// above the ones there were.
    fn accept(
        &mut self,
        mut page: Vec<body::PreparedCommit>,
        next: Option<usize>,
        searched: bool,
    ) -> usize {
        let Some(mut read) = self.reread.take() else {
            self.append(page, next);
            return 0;
        };
        // the matches of a search leave out parents, so nothing in the
        // page tells that the ones below it are the same
        if !searched
            && read.is_empty()
            && let Some(added) = self.prepend_new(&mut page)
        {
            return added;
        }
        read.append(&mut page);
        let known = self.commits.len();
        let selected = self.commits.get(self.selected);
        let kept = selected.is_none_or(|old| read.iter().any(|new| new.meta.id == old.meta.id));
        // a commit that a rebase dropped is not looked for to the end
        if next.is_some() && (read.len() < known || !kept && read.len() < 2 * known) {
            self.reread = Some(read);
            return 0;
        }
        let place = |old: Option<&body::PreparedCommit>| {
            old.and_then(|old| read.iter().position(|new| new.meta.id == old.meta.id))
                .unwrap_or_default()
        };
        let added = place(self.commits.first());
        *self = Self {
            selected: place(self.commits.get(self.selected)),
            pick: self.pick,
            commits: read,
            next,
            loaded: true,
            reread: None,
        };
        added
    }

    /// Puts the commits made since the last read, which `page` starts
    /// with, above the ones read before, and returns how many they are.
    /// None when the rest of the history may differ too: the old tip is
    /// gone, or a merge brought other commits in below it.
    fn prepend_new(&mut self, page: &mut Vec<body::PreparedCommit>) -> Option<usize> {
        let tip = &self.commits.first()?.meta.id;
        let added = page.iter().position(|commit| commit.meta.id == *tip)?;
        let known = &page[..=added];
        let same = known[..added]
            .iter()
            .flat_map(|commit| &commit.meta.parents)
            .all(|parent| known.iter().any(|commit| commit.meta.id == *parent));
        if !same {
            return None;
        }
        self.commits.splice(..0, page.drain(..added));
        self.selected += added;
        self.next = self.next.map(|next| next + added);
        Some(added)
    }
}

/// One side's files and their added and removed lines.
type SideFiles = (Arc<[File]>, (u64, u64));

/// The uncommitted files the History inspector lists, per side.
struct Uncommitted([SideFiles; 3]);

impl Uncommitted {
    fn new(changes: &[WorktreeFile]) -> Self {
        Self(WorktreeSide::ALL.map(|side| {
            let files: Vec<File> = changes
                .iter()
                .filter(|change| side.includes(change.group))
                .map(|change| change.file.clone())
                .collect();
            let totals = totals(&files);
            (files.into(), totals)
        }))
    }

    fn side(&self, side: WorktreeSide) -> &SideFiles {
        &self.0[side as usize]
    }
}

fn totals(files: &[File]) -> (u64, u64) {
    files.iter().fold((0_u64, 0_u64), |(a, r), file| {
        (a.saturating_add(file.added), r.saturating_add(file.removed))
    })
}

type StackPatches = BTreeMap<usize, diff::PreparedPatch>;

#[derive(Default)]
// view mode, focus and picker visibility are independent
#[allow(clippy::struct_excessive_bools)]
struct Patch {
    trees: Option<Trees>,
    files: Option<Arc<[File]>>,
    groups: Vec<ChangeGroup>,
    totals: (u64, u64),
    selected: usize,

    patches: StackPatches,
    changed_group: Option<usize>,
    jump: Option<usize>,
    file_picker: bool,
    split: bool,
}

impl Patch {
    fn set_files(&mut self, files: Vec<File>) {
        self.totals = totals(&files);
        self.files = Some(files.into());
    }

    fn clear(&mut self, trees: Option<Trees>) {
        *self = Self {
            trees,
            split: self.split,
            ..Self::default()
        };
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Received {
    Answer(Answer),
    Commit(body::PreparedCommit),
    History {
        commits: Vec<body::PreparedCommit>,
        next: Option<usize>,
        total: Option<usize>,
    },
    Patch(diff::PreparedPatch),
}

impl Received {
    fn from_shared(answer: Arc<Answer>) -> Self {
        if let Answer::Patch(patch) = &*answer {
            return Self::Patch(diff::PreparedPatch::new(patch));
        }
        match Arc::unwrap_or_clone(answer) {
            Answer::Commit(commit) => Self::Commit(body::PreparedCommit::new(commit)),
            Answer::History(page) => Self::History {
                commits: page
                    .commits
                    .into_iter()
                    .map(body::PreparedCommit::new)
                    .collect(),
                next: page.next,
                total: page.total,
            },
            answer => Self::Answer(answer),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorktreeSide {
    Unstaged,
    Staged,
    Conflicted,
}

impl WorktreeSide {
    /// In the order History lists them, which the counts are indexed by.
    const ALL: [Self; 3] = [Self::Unstaged, Self::Staged, Self::Conflicted];

    fn label(self) -> &'static str {
        match self {
            Self::Unstaged => "Unstaged changes",
            Self::Staged => "Staged changes",
            Self::Conflicted => "Unresolved conflicts",
        }
    }

    /// What its tab says when it has no files.
    fn empty(self) -> &'static str {
        match self {
            Self::Unstaged => "No unstaged changes. Committed work is in History.",
            Self::Staged => "No staged changes. Committed work is in History.",
            Self::Conflicted => "No unresolved conflicts.",
        }
    }

    fn includes(self, group: ChangeGroup) -> bool {
        matches!(
            (self, group),
            (
                Self::Unstaged,
                ChangeGroup::Unstaged | ChangeGroup::Untracked
            ) | (Self::Staged, ChangeGroup::Staged)
                | (Self::Conflicted, ChangeGroup::Conflicted)
        )
    }
}

enum OpenReview {
    Commit(OpenCommit),
    /// A side of the worktree, at a file of it when one is named.
    Worktree(WorktreeSide, Option<String>),
    Pull(OpenPull),
}

struct OpenCommit {
    id: String,
    file: Option<String>,
    split: bool,
}

struct OpenPull {
    number: u64,
    scope: Option<Scope>,
    title: Option<String>,
    /// The repository the window was opened for, when its caller named one:
    /// the tab refuses a checkout that resolves anywhere else.
    repository: Option<GitHubRepository>,
    /// A monitoring window, whose refusal names no inbox to go back to.
    monitor: bool,
}

impl OpenPull {
    fn target(&self) -> PullTarget {
        PullTarget {
            number: self.number,
            repository: self
                .repository
                .clone()
                .or_else(|| self.scope.as_ref().map(|scope| scope.repository.clone())),
        }
    }
}

struct ReviewRequest {
    operation: Operation,
    stack: Option<StackRoute>,
}

impl From<Operation> for ReviewRequest {
    fn from(operation: Operation) -> Self {
        Self {
            operation,
            stack: None,
        }
    }
}

/// The comment and the unanswered write of a pull request whose tab was
/// closed. It lasts as long as the window.
pub(crate) struct PullDraft {
    machine: Arc<str>,
    root: String,
    target: PullTarget,
    act: act::Act,
}

/// The restorable identity of a pull request tab: its number and the GitHub
/// repository the checkout resolved for it. The repository is additive; a
/// record written before it existed still names its pull request, and the
/// next resolution fills it in.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct PullTarget {
    pub number: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repository: Option<GitHubRepository>,
}

impl PullTarget {
    /// Whether both names are the same pull request. A known repository must
    /// agree; an unknown one does not contradict.
    pub(crate) fn same_pull(&self, other: &Self) -> bool {
        self.number == other.number
            && match (&self.repository, &other.repository) {
                (Some(one), Some(two)) => same_repository(one, two),
                _ => true,
            }
    }
}

impl<'de> serde::Deserialize<'de> for PullTarget {
    fn deserialize<D: serde::Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        #[derive(serde::Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Number(u64),
            Named {
                number: u64,
                #[serde(default)]
                repository: Option<GitHubRepository>,
            },
        }
        Ok(match Raw::deserialize(input)? {
            Raw::Number(number) => Self {
                number,
                repository: None,
            },
            Raw::Named { number, repository } => Self { number, repository },
        })
    }
}

/// Where `path` is in `files`, whose names start at the root of the
/// checkout: a path from a session names the same file in full.
fn place(files: &[File], path: &str) -> Option<usize> {
    let named = |file: &File| !file.unreadable_path && file.path == path;
    files.iter().position(named).or_else(|| {
        files.iter().position(|file| {
            !file.unreadable_path
                && path.starts_with('/')
                && path
                    .strip_suffix(&*file.path)
                    .is_some_and(|root| root.ends_with('/'))
        })
    })
}

/// Two names are the same GitHub repository when their owner and name agree
/// and neither host contradicts the other. The host is the one identity the
/// origin's web URL adds; its scheme, path and credentials may differ between
/// the ways an origin is written.
pub(crate) fn same_repository(one: &GitHubRepository, two: &GitHubRepository) -> bool {
    one.owner.eq_ignore_ascii_case(&two.owner)
        && one.name.eq_ignore_ascii_case(&two.name)
        && (repository_host(one).is_empty()
            || repository_host(two).is_empty()
            || repository_host(one).eq_ignore_ascii_case(repository_host(two)))
}

fn repository_host(repository: &GitHubRepository) -> &str {
    let url = repository.web_url.trim();
    let url = url.split_once("://").map_or(url, |(_, rest)| rest);
    let url = url.rsplit_once('@').map_or(url, |(_, rest)| rest);
    url.split(['/', ':']).next().unwrap_or_default()
}

struct StackRoute {
    files: Arc<[File]>,
    index: usize,
    /// The change group a worktree patch belongs to; a stack patch reads one
    /// tree at one index and names no group.
    group: Option<ChangeGroup>,
}

impl StackRoute {
    fn matches(
        &self,
        current: &Patch,
        trees: Option<&Trees>,
        path: &str,
        compare_path: impl FnOnce(),
    ) -> bool {
        current.trees.as_ref() == trees
            && current
                .files
                .as_ref()
                .is_some_and(|files| Arc::ptr_eq(files, &self.files))
            && (self.group.is_none() || current.groups.get(self.index) == self.group.as_ref())
            && self.files.get(self.index).is_some_and(|file| {
                if !previewable(file) {
                    return false;
                }
                compare_path();
                file.path == path
            })
    }
}

#[allow(clippy::struct_excessive_bools)] // independent control, fetch and presentation state
pub struct Review {
    pub(crate) label: String,
    pub(crate) machine: Arc<str>,
    pub(crate) root: String,
    pub(crate) commit: Option<String>,
    pub(crate) worktree: Option<WorktreeSide>,
    requested_machine: Arc<str>,
    picker: RepositoryPicker,
    initial_file: Option<String>,
    repo: Option<Repository>,
    initialized: bool,
    pinned: Option<body::PreparedCommit>,
    reader: Option<Box<pinned::Reader>>,
    reader_generation: u64,
    worktree_rows: [usize; 3],
    /// Whether the server said what is uncommitted yet.
    worktree_counted: bool,
    worktree_summary_unavailable: bool,
    worktree_roster_unavailable: bool,
    worktree_total: usize,
    worktree_refresh: bool,
    refresh_selected: Option<usize>,
    refresh_patches: Vec<usize>,
    last_refreshed_patch: Option<usize>,
    worktree_pending: Option<u64>,
    head_pending: Option<u64>,
    live_after: Option<ev_host::Time>,
    mode: Mode,
    history: History,
    uncommitted: Option<Uncommitted>,
    /// this frame's inspector lists uncommitted files
    inspecting: bool,
    inspector_width: f32,
    inspector_drag: Option<f32>,
    pulls: pulls::Pulls,
    pull: Option<pull::Pull>,
    search: TextFieldState,
    search_after: Option<ev_host::Time>,
    history_reset_scroll: bool,
    /// Commits put above the list since it was last drawn.
    history_added: usize,
    graph: graph::Graph,
    sha_copy: page::ShaCopy,
    patch: Patch,
    diff: diff::Diff,
    diff_dirty: bool,
    reset_diff: bool,
    drawn_split: bool,
    ticket: u64,
    pending: Option<(u64, ReviewRequest)>,
    error: Option<String>,
    more: bool,
}

impl Review {
    /// Rows presented by the expanded commit message.
    #[cfg(feature = "probe")]
    pub fn commit_body_rows(&self) -> impl Iterator<Item = ev_ui::surface::ShownRow<'_>> {
        self.reader.iter().flat_map(|reader| reader.body_rows())
    }

    /// Rows presented by the active patch.
    #[cfg(feature = "probe")]
    pub fn patch_rows(&self) -> impl Iterator<Item = ev_ui::surface::ShownRow<'_>> {
        self.diff.view.surface().shown_rows()
    }

    /// Ticket of the current Git review request.
    #[cfg(feature = "probe")]
    pub fn pending_patch_ticket(&self) -> Option<u64> {
        self.pending.as_ref().and_then(|(ticket, request)| {
            matches!(request.operation, Operation::Patch { .. }).then_some(*ticket)
        })
    }

    /// Patch extent declared and expected at entry to reader layout.
    #[cfg(feature = "probe")]
    pub fn patch_extents(&self) -> Option<(f64, f64)> {
        self.reader.as_ref()?.patch_extents
    }

    /// The patch clip after its sticky file header covered the top.
    #[cfg(feature = "probe")]
    pub fn patch_clip(&self) -> ev_draw::geom::Rect {
        self.diff.view.presented_clip()
    }

    /// The filename in the sticky header above the presented code.
    #[cfg(feature = "probe")]
    pub fn sticky_patch_path(&self) -> Option<&str> {
        let view = &self.diff.view;
        if view.presented_clip().y <= view.surface().shown_viewport().y {
            return None;
        }
        self.reader.as_ref()?.sticky_path()
    }

    pub(crate) fn new(
        cx: &Context,
        machine: Arc<str>,
        root: String,
        commit: Option<String>,
    ) -> Self {
        Self {
            label: commit.as_deref().map_or("Changes", short_id).to_owned(),
            requested_machine: Arc::clone(&machine),
            picker: RepositoryPicker::new(root.clone()),
            machine,
            root,
            reader: None,
            reader_generation: 0,
            commit,
            initial_file: None,
            repo: None,
            initialized: false,
            pinned: None,
            worktree: None,
            worktree_rows: [0; 3],
            worktree_counted: false,
            worktree_summary_unavailable: false,
            worktree_roster_unavailable: false,
            worktree_total: 0,
            worktree_refresh: false,
            refresh_selected: None,
            refresh_patches: Vec::new(),
            last_refreshed_patch: None,
            worktree_pending: None,
            head_pending: None,
            live_after: None,
            mode: Mode::default(),
            history: History::default(),
            uncommitted: None,
            inspecting: false,
            inspector_width: page::INSPECTOR_WIDTH,
            inspector_drag: None,
            pulls: pulls::Pulls::default(),
            pull: None,
            search: TextFieldState::new(),
            search_after: None,
            history_reset_scroll: false,
            history_added: 0,
            graph: graph::Graph::default(),
            sha_copy: page::ShaCopy::default(),
            patch: Patch::default(),
            diff: diff::Diff::new(cx),
            diff_dirty: true,
            reset_diff: true,
            drawn_split: false,
            ticket: 0,
            pending: None,
            error: None,
            more: false,
        }
    }

    pub(crate) fn workspace(&self) -> Option<&str> {
        (self.pull.is_none() && self.commit.is_none() && self.picker.workspace != self.root)
            .then_some(self.picker.workspace.as_str())
    }

    /// Whether this tab reads a pull request.
    pub(crate) fn is_pull(&self) -> bool {
        self.pull.is_some()
    }

    /// The pull request this tab reads, when it is one.
    pub(crate) fn pull_target(&self) -> Option<PullTarget> {
        self.pull.as_ref().map(pull::Pull::target)
    }

    /// Makes this Review the tab of one pull request. The route is resolved
    /// when the tab opens from the inbox; a restored tab resolves it again.
    fn set_pull(
        &mut self,
        target: PullTarget,
        scope: Option<Scope>,
        title: Option<String>,
        monitor: bool,
    ) {
        let number = target.number;
        self.pull = Some(pull::Pull::new(target, scope, title, monitor));
        self.commit = None;
        self.worktree = None;
        self.label = self
            .pull
            .as_ref()
            .map_or_else(|| format!("#{number}"), pull::Pull::label);
    }

    /// What closing this pull request's tab would lose.
    pub(crate) fn into_pull_draft(self) -> Option<PullDraft> {
        let pull = self.pull?;
        Some(PullDraft {
            machine: self.machine,
            root: self.root,
            target: pull.target(),
            act: pull.into_act()?,
        })
    }

    /// Goes on with what an earlier tab of this pull request left.
    fn resume_pull(&mut self, drafts: &mut Vec<PullDraft>) {
        let Some(pull) = &mut self.pull else {
            return;
        };
        let target = pull.target();
        let left = drafts.iter().position(|draft| {
            draft.machine == self.machine
                && draft.root == self.root
                && draft.target.same_pull(&target)
        });
        if let Some(at) = left {
            pull.resume(drafts.swap_remove(at).act);
        }
    }

    pub(crate) fn restore_pull(&mut self, target: PullTarget) {
        self.set_pull(target, None, None, false);
    }

    pub(crate) fn set_worktree(&mut self, side: WorktreeSide) {
        self.worktree = Some(side);
        side.label().clone_into(&mut self.label);
    }

    pub(crate) fn restore_workspace(&mut self, workspace: &str) {
        workspace.clone_into(&mut self.picker.workspace);
    }

    /// The commit whose files the page shows.
    fn target(&self) -> Option<&Commit> {
        if self.pull.is_some() {
            None
        } else if self.commit.is_some() {
            self.pinned.as_ref().map(|commit| &commit.meta)
        } else if self.worktree.is_none()
            && self.mode == Mode::History
            && self.selected_side().is_none()
        {
            self.history
                .commits
                .get(self.history.selected)
                .map(|commit| &commit.meta)
        } else {
            None
        }
    }

    /// The uncommitted side History has selected, which stands before any
    /// commit. A search lists commits only.
    fn selected_side(&self) -> Option<WorktreeSide> {
        if self.stacked() || !self.search.text().trim().is_empty() {
            return None;
        }
        let dirty = |side: &WorktreeSide| self.worktree_rows[*side as usize] != 0;
        match self.history.pick {
            Pick::Commit => None,
            Pick::Side(side) if dirty(&side) => Some(side),
            _ => WorktreeSide::ALL.into_iter().find(dirty),
        }
    }

    /// Whether History does not know yet what stands before HEAD: showing
    /// HEAD then would be replaced at once by the uncommitted files.
    fn side_unknown(&self) -> bool {
        !self.worktree_counted
            && !self.worktree_summary_unavailable
            && self.history.pick == Pick::Auto
            && self.search.text().trim().is_empty()
    }

    fn accept_uncommitted(&mut self, changes: &[WorktreeFile]) {
        let uncommitted = Uncommitted::new(changes);
        self.worktree_rows = WorktreeSide::ALL.map(|side| uncommitted.side(side).0.len());
        self.worktree_total = changes.len();
        self.worktree_counted = true;
        self.worktree_summary_unavailable = false;
        self.uncommitted = Some(uncommitted);
    }

    fn invalidate(&mut self) {
        self.pending = None;
        self.error = None;
        self.more = false;
    }

    fn sync_patch(&mut self) {
        // each frame asks: compare before copying the ids
        let target = self.target();
        let same = match (&self.patch.trees, target) {
            (Some(trees), Some(commit)) => {
                trees.head == commit.id && trees.base.as_ref() == commit.parents.first()
            }
            (None, None) => true,
            _ => false,
        };
        if !same {
            let trees = target.map(Commit::trees);
            self.invalidate();
            self.clear_patch(trees);
            self.reset_diff = true;
            self.diff_dirty = true;
        }
    }

    fn next(&mut self, ui: &mut Ui) -> Option<(u64, Query)> {
        if self.pull.is_some() {
            return None;
        }
        if let Some(query) = self.picker.next() {
            self.ticket += 1;
            self.picker.pending = Some(self.ticket);
            return Some((self.ticket, query));
        }
        if self.pending.is_some() {
            return None;
        }
        let request = self.review_operation(ui)?;
        self.sync_patch();
        self.ticket += 1;
        // older commits asked for meanwhile follow the ones read again
        self.more &= self.history.reread.is_some();
        let operation = request.operation.clone();
        self.pending = Some((self.ticket, request));
        Some((
            self.ticket,
            Query {
                root: self.root.clone(),
                operation,
            },
        ))
    }

    fn review_operation(&mut self, ui: &mut Ui) -> Option<ReviewRequest> {
        if self.worktree_refresh && !self.roster_in_flight() {
            return Some(Operation::WorktreeWithConflicts.into());
        }
        if self.error.is_some() {
            return None;
        }
        if self.mode == Mode::History
            && let Some(after) = self.search_after
        {
            if ui.input().time < after {
                ui.request_frame_at(after);
                return None;
            }
            self.search_after = None;
        }
        if let Some(commit) = &self.commit {
            if self.pinned.is_none() {
                Some(Operation::Commit { id: commit.clone() }.into())
            } else {
                self.patch_request()
            }
        } else if self.worktree.is_some() {
            if self.patch.files.is_none() && !self.worktree_roster_unavailable {
                Some(Operation::WorktreeWithConflicts.into())
            } else {
                self.patch_request()
            }
        } else if let Some(repo) = &self.repo {
            if self.mode == Mode::Pulls {
                return None;
            }
            if !self.history.loaded
                || self.history.reread.is_some()
                || self.more && self.history.next.is_some()
            {
                Some(
                    Operation::History {
                        scope: HistoryScope::Tips {
                            commits: repo.head.iter().cloned().collect(),
                            search: self.search.text().trim().to_owned(),
                        },
                        offset: match &self.history.reread {
                            Some(read) => read.len(),
                            None => self.history.next.unwrap_or_default(),
                        },
                    }
                    .into(),
                )
            } else if self.inspecting
                && self.uncommitted.is_none()
                && !self.worktree_summary_unavailable
                && !self.roster_in_flight()
            {
                Some(Operation::WorktreeWithConflicts.into())
            } else {
                self.patch_request()
            }
        } else {
            Some(Operation::Discover.into())
        }
    }

    fn patch_request(&mut self) -> Option<ReviewRequest> {
        if self.patch.files.is_none() {
            let trees = self.target()?.trees();
            return Some(Operation::Files { trees }.into());
        }
        if !self.stacked() {
            return None;
        }
        let files = self.patch.files.as_ref()?;
        let selected = self.patch.jump.unwrap_or(self.patch.selected);
        let index = if let Some(index) = self.refresh_selected.take() {
            index
        } else if previewable(files.get(selected)?) && !self.patch.patches.contains_key(&selected) {
            selected
        } else {
            self.diff.waiting().or_else(|| {
                let index = self.refresh_patches.pop()?;
                self.last_refreshed_patch = Some(index);
                Some(index)
            })?
        };
        self.refresh_patches.retain(|&entry| entry != index);
        let file = files.get(index)?;
        if !previewable(file) {
            return None;
        }
        let path = file.path.clone();
        let stack = |group| StackRoute {
            files: Arc::clone(files),
            index,
            group,
        };
        if self.worktree.is_some() {
            let group = self.patch.groups[index];
            Some(ReviewRequest {
                operation: Operation::WorktreePatch { group, path },
                stack: Some(stack(Some(group))),
            })
        } else {
            self.target().map(Commit::trees).map(|trees| ReviewRequest {
                operation: Operation::Patch { trees, path },
                stack: Some(stack(None)),
            })
        }
    }

    fn stacked(&self) -> bool {
        self.commit.is_some() || self.worktree.is_some()
    }

    /// Whether what is on screen needs every uncommitted file, not counts.
    fn reads_roster(&self) -> bool {
        self.worktree.is_some() || self.inspecting
    }

    /// How long the visible worktree roster waits before it is polled again.
    /// The Changes page keeps its 3s summary cadence: a summary is a much
    /// smaller request than the full stacked roster.
    fn idle_gap(&self) -> Duration {
        if self.reads_roster() && self.worktree_total >= WORKTREE_LARGE_ROWS {
            WORKTREE_IDLE_LARGE
        } else {
            WORKTREE_IDLE
        }
    }

    /// Whether a full roster request is in flight or queued behind the
    /// current request.
    fn roster_in_flight(&self) -> bool {
        self.worktree_pending.is_some()
            || self
                .pending
                .as_ref()
                .is_some_and(|(_, request)| request.operation == Operation::WorktreeWithConflicts)
    }

    /// Whether an explicit roster refresh can be accepted now. A press
    /// while a roster request is in flight is absorbed by that request; a
    /// press while a patch is in flight is queued until it answers.
    fn can_refresh_worktree(&self) -> bool {
        self.worktree.is_some() && !self.worktree_refresh && !self.roster_in_flight()
    }

    fn request_worktree_refresh(&mut self) {
        if self.can_refresh_worktree() {
            self.worktree_refresh = true;
        }
    }

    fn live_queries(&mut self, ui: &mut Ui) -> impl Iterator<Item = (u64, Query)> + use<> {
        let mut queries = [None, None];
        if self.pull.is_none()
            && self.commit.is_none()
            && self.mode == Mode::History
            && self.picker.requested.is_none()
            && (self.repo.is_some() || self.worktree.is_some() && self.patch.files.is_some())
        {
            let now = ui.now();
            let was_scheduled = self.live_after.is_some();
            let due = self.live_after.is_none_or(|after| now >= after);
            if due {
                self.live_after = Some(now + self.idle_gap());
                if !self.roster_in_flight() {
                    self.ticket += 1;
                    self.worktree_pending = Some(self.ticket);
                    queries[0] = Some((
                        self.ticket,
                        Query {
                            root: self.root.clone(),
                            operation: if self.reads_roster() {
                                Operation::WorktreeWithConflicts
                            } else {
                                Operation::WorktreeSummary
                            },
                        },
                    ));
                }
                if was_scheduled && self.worktree.is_none() && self.head_pending.is_none() {
                    self.ticket += 1;
                    self.head_pending = Some(self.ticket);
                    queries[1] = Some((
                        self.ticket,
                        Query {
                            root: self.root.clone(),
                            operation: Operation::HistoryTip,
                        },
                    ));
                }
            }
            if let Some(after) = self.live_after {
                ui.request_frame_at(after);
            }
        }
        queries.into_iter().flatten()
    }

    fn live_answer(
        &mut self,
        now: Time,
        ticket: u64,
        answer: &Result<Received, RequestError>,
    ) -> Option<bool> {
        if self.worktree_pending == Some(ticket) {
            self.worktree_pending = None;
            if self.worktree.is_some() {
                self.worktree_answer(now, answer);
            } else if let Ok(Received::Answer(Answer::WorktreeSummary(summary))) = answer {
                self.worktree_rows = [summary.unstaged, summary.staged, summary.conflicted];
                self.worktree_counted = true;
                self.worktree_summary_unavailable = false;
                // the counts may have moved past the files read before
                self.uncommitted = None;
            } else if let Ok(Received::Answer(Answer::Worktree(changes))) = answer {
                self.accept_uncommitted(changes);
            } else {
                self.worktree_summary_unavailable = true;
            }
            return Some(true);
        }
        if self.head_pending == Some(ticket) {
            self.head_pending = None;
            if let Ok(Received::Answer(Answer::HistoryTip(repo))) = answer
                && let Some(previous) = self.repo.as_mut()
            {
                if previous.head != repo.head {
                    self.history.reread = Some(Vec::new());
                    if self.pending.as_ref().is_some_and(|(_, request)| {
                        matches!(request.operation, Operation::History { .. })
                    }) {
                        self.pending = None;
                    }
                }
                previous.head.clone_from(&repo.head);
                previous.branch.clone_from(&repo.branch);
            }
            return Some(true);
        }
        None
    }

    fn worktree_answer(&mut self, now: Time, answer: &Result<Received, RequestError>) {
        if self.worktree.is_none() {
            // the History inspector's first read of its files
            match answer {
                Ok(Received::Answer(Answer::Worktree(changes))) => self.accept_uncommitted(changes),
                _ => self.worktree_summary_unavailable = true,
            }
        } else if let Ok(Received::Answer(Answer::Worktree(changes))) = answer {
            self.accept_worktree(now, changes);
        } else {
            self.worktree_refresh = false;
            self.worktree_roster_unavailable = true;
            self.live_after = Some(now + self.idle_gap());
        }
    }

    fn accept_worktree(&mut self, now: Time, changes: &[WorktreeFile]) {
        let Some(side) = self.worktree else {
            return;
        };
        let explicit = std::mem::take(&mut self.worktree_refresh);
        self.worktree_total = changes.len();
        self.worktree_roster_unavailable = false;
        // a full answer is a fresh roster: the next idle poll waits from
        // here, so opening or refreshing never repeats its own request. it
        // also proves the reader can read the repository again.
        self.live_after = Some(now + self.idle_gap());
        self.error = None;
        let changes = changes.iter().filter(|change| side.includes(change.group));
        let same = self.patch.files.as_ref().is_some_and(|files| {
            changes.clone().map(|c| (c.group, &c.file)).eq(self
                .patch
                .groups
                .iter()
                .copied()
                .zip(files.iter()))
        });
        let mut kept = true;
        if !same {
            let (groups, files): (Vec<_>, Vec<_>) =
                changes.map(|c| (c.group, c.file.clone())).unzip();
            let asked = self.initial_file.take();
            let asked = asked.and_then(|path| place(&files, &path));
            self.invalidate();
            kept = self.keep_patches(&groups, &files);
            if !kept {
                self.clear_patch(None);
                self.reset_diff = true;
            }
            self.patch.groups = groups;
            self.patch.set_files(files);
            if let Some(index) = asked {
                self.pick_file(index);
            }
            self.diff_dirty = true;
        }
        if !kept {
            return;
        }
        self.queue_patch_refresh();
        // read the selected patch before resuming the passive batch.
        if explicit {
            let index = self.patch.jump.unwrap_or(self.patch.selected);
            if self
                .patch
                .files
                .as_ref()
                .and_then(|files| files.get(index))
                .is_some_and(previewable)
            {
                self.refresh_selected = Some(index);
            }
        }
    }

    /// Moves what was read of the listed files to their places in a new
    /// list, so that a reader stays where they are. Files with new counts
    /// are read again. False when nothing is drawn yet.
    fn keep_patches(&mut self, groups: &[ChangeGroup], files: &[File]) -> bool {
        let Some(old) = self.patch.files.clone().filter(|_| !self.reset_diff) else {
            return false;
        };
        let places: HashMap<&str, usize> = old
            .iter()
            .enumerate()
            .map(|(index, file)| (file.path.as_str(), index))
            .collect();
        let counts = |file: &File| (file.added, file.removed);
        let mut next = 0;
        // the old place of each file: they ascend, a file that moved up is new
        let from: Vec<Option<usize>> = groups
            .iter()
            .zip(files)
            .map(|(group, file)| {
                let was = *places.get(file.path.as_str())?;
                let (added, removed) = counts(file);
                let before = File {
                    added,
                    removed,
                    ..old[was].clone()
                };
                let kept = was >= next && self.patch.groups[was] == *group && before == *file;
                kept.then(|| {
                    next = was + 1;
                    was
                })
            })
            .collect();
        let split = self.drawn_split;
        let Some(reader) = &mut self.reader else {
            return false;
        };
        if !reader.relist(&mut self.diff, files, &from, split) {
            return false;
        }
        let now = |was: usize| from.iter().position(|&from| from == Some(was));
        self.refresh_selected = self.refresh_selected.and_then(now);
        self.last_refreshed_patch = self.last_refreshed_patch.and_then(now);
        let queued = std::mem::take(&mut self.refresh_patches);
        self.refresh_patches = queued.into_iter().filter_map(now).collect();
        self.patch.jump = self.patch.jump.and_then(now);
        // a selected file that is gone leaves the one after it
        let selected = self.patch.selected;
        self.patch.selected = from
            .iter()
            .position(|from| from.is_some_and(|was| was >= selected))
            .unwrap_or(files.len().saturating_sub(1));
        self.patch.changed_group = None;
        let mut read = std::mem::take(&mut self.patch.patches);
        for (index, was) in from.iter().enumerate() {
            let Some((was, patch)) = was.and_then(|was| Some((was, read.remove(&was)?))) else {
                continue;
            };
            self.patch.patches.insert(index, patch);
            if counts(&files[index]) != counts(&old[was]) && !self.refresh_patches.contains(&index)
            {
                self.refresh_patches.push(index);
            }
        }
        true
    }

    fn clear_patch(&mut self, trees: Option<Trees>) {
        self.refresh_selected = None;
        self.refresh_patches.clear();
        self.last_refreshed_patch = None;
        self.patch.clear(trees);
    }

    fn queue_patch_refresh(&mut self) {
        if !self.refresh_patches.is_empty() {
            return;
        }
        // a rewrite can keep the same counts; revisit visible patches in
        // bounded batches without replacing work still in the queue.
        let visible = || {
            self.diff
                .visible_files()
                .filter(|i| self.patch.patches.contains_key(i))
        };
        let start = self
            .last_refreshed_patch
            .and_then(|last| visible().position(|i| i == last))
            .map_or(0, |at| at + 1);
        self.refresh_patches
            .extend(visible().skip(start).chain(visible().take(start)).take(8));
        self.refresh_patches.reverse();
    }

    fn adopt_stack(&mut self, split: bool, reset: bool, visit: impl FnMut()) {
        let files = self.patch.files.as_deref().expect("declared patch");
        let changed = self.patch.changed_group.take();
        self.diff
            .show_stack_observed(files, &self.patch.patches, split, reset, changed, visit);
        self.diff_dirty = false;
    }

    fn answer(&mut self, now: Time, ticket: u64, answer: Result<Received, RequestError>) -> bool {
        self.answer_observed(now, ticket, answer, || {})
    }

    #[inline]
    fn answer_observed(
        &mut self,
        now: Time,
        ticket: u64,
        answer: Result<Received, RequestError>,
        compare_path: impl FnOnce(),
    ) -> bool {
        if let Some(accepted) = self.live_answer(now, ticket, &answer) {
            return accepted;
        }
        let (request, choosing) = if self.picker.pending == Some(ticket) {
            self.picker.pending = None;
            if self.picker.requested.take().is_none() {
                self.picker.checkouts = Some(match answer {
                    Ok(Received::Answer(Answer::Checkouts(checkouts))) => {
                        if !checkouts.machine.is_empty() {
                            self.machine = Arc::from(checkouts.machine.as_str());
                        }
                        Ok(checkouts)
                    }
                    _ => Err(()),
                });
                return true;
            }
            (Operation::Discover.into(), true)
        } else if let Some((_, request)) = self.pending.take_if(|(active, _)| *active == ticket) {
            (request, false)
        } else {
            return false;
        };
        if request.operation == Operation::WorktreeWithConflicts {
            self.worktree_answer(now, &answer);
            return true;
        }
        let answer = match answer {
            Ok(answer) => answer,
            Err(error) => {
                self.answer_error(now, choosing, &request, &error, compare_path);
                return true;
            }
        };
        let ReviewRequest { operation, stack } = request;
        match (answer, operation) {
            (Received::Answer(Answer::Repository(repo)), Operation::Discover) => {
                self.accept_repository(repo, choosing);
            }
            (
                Received::History { commits, next, .. },
                Operation::History {
                    scope: HistoryScope::Tips { search, .. },
                    ..
                },
            ) => {
                self.history_added += self.history.accept(commits, next, !search.is_empty());
                if search.is_empty() {
                    self.graph.rebuild(&self.history.commits);
                }
            }
            (Received::Commit(commit), Operation::Commit { .. }) => {
                self.label = format!("{} · {}", short_id(&commit.meta.id), commit.meta.subject);
                self.pinned = Some(commit);
            }
            (Received::Answer(Answer::Files(files)), Operation::Files { .. }) => {
                if let Some(path) = self.initial_file.take()
                    && let Some(index) = place(&files, &path)
                {
                    self.patch.selected = index;
                    self.patch.jump = Some(index);
                }
                self.patch.set_files(files);
            }
            // a stale route still consumes its ticket; the frame requested
            // for every answer lets the current list dispatch its own request
            (Received::Patch(patch), Operation::Patch { path, trees }) => {
                if let Some(route) = stack
                    .as_ref()
                    .filter(|route| route.matches(&self.patch, Some(&trees), &path, compare_path))
                {
                    self.accept_patch(route, patch);
                }
            }
            (Received::Patch(patch), Operation::WorktreePatch { path, .. }) => {
                if let Some(route) = stack
                    .as_ref()
                    .filter(|route| route.matches(&self.patch, None, &path, compare_path))
                {
                    self.accept_patch(route, patch);
                }
            }
            _ if choosing => {
                self.picker.error =
                    Some("The server returned a different review result.".to_owned());
            }
            _ => self.error = Some("The server returned a different review result.".to_owned()),
        }
        self.sync_patch();
        true
    }

    fn answer_error(
        &mut self,
        now: Time,
        choosing: bool,
        request: &ReviewRequest,
        error: &RequestError,
        compare_path: impl FnOnce(),
    ) {
        if choosing {
            self.picker.error = Some(error.to_string());
            return;
        }
        let ReviewRequest { operation, stack } = request;
        if *operation == Operation::Discover && !self.initialized && self.picker.auto_prompt {
            self.picker.open();
        }
        if matches!(operation, Operation::History { offset, .. } if *offset > 0)
            && self.history.reread.is_none()
        {
            self.more = true;
        }
        let message = error.to_string();
        if let Operation::WorktreePatch { group, path } = operation
            && let Some(refusal) = legacy_preview_refusal(*group, error)
        {
            if let Some(route) = stack
                .as_ref()
                .filter(|route| route.matches(&self.patch, None, path, compare_path))
            {
                self.accept_patch(route, diff::PreparedPatch::unavailable(refusal));
            }
            // a stale route consumed this ticket and its refusal
            // named a list that is no longer shown
            return;
        }
        if self.worktree.is_some() {
            // keep the idle roster cadence after a patch failure
            self.live_after = Some(now + self.idle_gap());
        }
        self.error = Some(
            if matches!(operation, Operation::WorktreePatch { .. })
                && message.contains("unknown variant `worktree")
            {
                "Update the server to view uncommitted changes.".to_owned()
            } else {
                message
            },
        );
    }

    fn accept_patch(&mut self, route: &StackRoute, patch: diff::PreparedPatch) {
        let index = route.index;
        if self.patch.patches.get(&index) == Some(&patch) {
            return;
        }
        if self.diff.patch_ready(index)
            && !self.reset_diff
            && let Some(file) = self.patch.files.as_ref().and_then(|files| files.get(index))
        {
            let split = self.drawn_split;
            let change = |diff: &mut diff::Diff| {
                // the rows of the file being read are all new ones
                let above = !diff.anchored_in(index);
                diff.update_stack_patch(index, file, &patch, split);
                above
            };
            if let Some(reader) = &mut self.reader {
                reader.keep_row(&mut self.diff, change);
            } else {
                change(&mut self.diff);
            }
            self.patch.patches.insert(index, patch);
        } else {
            self.patch.patches.insert(index, patch);
            // once more than one change is pending, the next draw must
            // reconcile the full map
            self.patch.changed_group = (!self.diff_dirty).then_some(index);
            self.diff_dirty = true;
        }
    }

    fn accept_repository(&mut self, repo: Repository, choosing: bool) {
        if choosing {
            self.picker.open = false;
            self.picker.focus = PickerFocus::Trigger;
            if repo.root == self.root && self.repo.is_some() {
                return;
            }
            self.reset_repository();
        }
        self.root.clone_from(&repo.root);
        if !repo.machine.is_empty() {
            self.machine = Arc::from(repo.machine.as_str());
        }
        self.initialized = true;
        self.repo = Some(repo);
    }

    fn reset_reader(&mut self) {
        self.reader = None;
        self.reader_generation = self.reader_generation.wrapping_add(1);
    }

    fn search_changed(&mut self, ui: &mut Ui, submit: bool) {
        self.search_after = (!submit).then(|| ui.input().time + Duration::from_millis(180));
        self.history = History::default();
        self.history_reset_scroll = true;
        self.reset_reader();
        self.invalidate();
        self.sync_patch();
        ui.request_frame();
    }

    fn mode(&mut self, mode: Mode) {
        if self.mode != mode {
            self.mode = mode;
            self.pulls = pulls::Pulls::default();
            self.reset_reader();
            self.live_after = None;
            self.clear_patch(None);
            self.diff_dirty = true;
            self.reset_diff = true;
            if !self
                .pending
                .as_ref()
                .is_some_and(|(_, request)| request.operation == Operation::Discover)
            {
                self.invalidate();
            }
            self.sync_patch();
        }
    }

    /// Turns to `path` of the changed files, now or once they are known.
    fn read_file(&mut self, path: String) {
        match self
            .patch
            .files
            .as_deref()
            .and_then(|files| place(files, &path))
        {
            Some(index) => self.pick_file(index),
            None => self.initial_file = Some(path),
        }
    }

    fn pick_file(&mut self, index: usize) {
        self.initial_file = None;
        self.patch.selected = index;
        self.patch.jump = Some(index);
    }

    fn refresh(&mut self) {
        if self.mode == Mode::Pulls {
            self.pulls.refresh();
        } else {
            self.pulls = pulls::Pulls::default();
        }
        self.invalidate();
        self.picker.auto_prompt = !self.initialized && !self.picker.open;
        self.repo = None;
        self.history = History::default();
        self.uncommitted = None;
        self.live_after = None;
        self.worktree_pending = None;
        self.worktree_refresh = false;
        self.worktree_roster_unavailable = false;
        self.worktree_total = 0;
        self.head_pending = None;
        self.history_reset_scroll = true;
        if self.commit.is_none() {
            self.reset_reader();
        }
        self.clear_patch(None);
        self.diff_dirty = true;
        self.reset_diff = true;
        self.sync_patch();
    }

    fn reset_repository(&mut self) {
        self.initialized = false;
        self.worktree_rows = [0; 3];
        self.worktree_counted = false;
        self.worktree_summary_unavailable = false;
        self.search.set_text("");
        self.search_after = None;
        // a new checkout has a different repository: its pull request
        // scope and pages do not carry over
        self.pulls = pulls::Pulls::default();
        self.refresh();
    }

    fn needs_visible_patch(&self) -> bool {
        self.stacked()
            && !self.reset_diff
            && self.pending.is_none()
            && self.error.is_none()
            && self
                .diff
                .waiting()
                .is_some_and(|index| !self.patch.patches.contains_key(&index))
    }
}

fn previewable(file: &File) -> bool {
    !file.binary
        && !file.unreadable_path
        && file.status != ev_protocol::git_review::FileStatus::Conflicted
}

/// Whole-message refusals from a server older than `Patch.unavailable`.
/// Only a worktree patch's own row becomes unavailable: routing,
/// repository, and version failures keep stopping the whole reader.
fn legacy_preview_refusal(group: ChangeGroup, error: &RequestError) -> Option<&str> {
    let RequestError::Failed(message) = error else {
        return None;
    };
    let file_local = matches!(
        (&**message, group),
        (
            "this untracked file is too large to preview"
                | "only regular untracked files can be previewed"
                | "the file is no longer untracked",
            ChangeGroup::Untracked,
        ) | (
            "the file did not change in this comparison",
            ChangeGroup::Staged | ChangeGroup::Unstaged,
        )
    );
    file_local.then_some(&**message)
}

fn short_id(id: &str) -> &str {
    id.char_indices().nth(7).map_or(id, |(end, _)| &id[..end])
}

impl Desk {
    /// Supplies the patch surface's inline preparation clock in a test.
    #[cfg(feature = "probe")]
    pub fn set_patch_clock(&mut self, serial: u64, clock: ev_ui::surface::Clock) {
        let view = self
            .views
            .list
            .iter_mut()
            .find(|view| view.serial == serial);
        let Some(Body::Review(review)) = view.map(|view| &mut view.body) else {
            panic!("expected a review view");
        };
        review.diff.view.surface_mut().set_clock(clock);
    }

    pub(crate) fn open_local_review(&mut self, root: String) {
        self.close_archives();
        self.close_machine_page();
        self.open_review(self.panes.command(), Arc::from(""), root, None);
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn open_unstaged_review(&mut self, root: String) {
        self.open_review(
            self.panes.command(),
            Arc::from(""),
            root,
            Some(OpenReview::Worktree(WorktreeSide::Unstaged, None)),
        );
    }

    /// Opens the reader of the pull request a monitoring window was started
    /// for. The tab resolves the checkout root on its own machine and
    /// refuses a repository that is not the one the window names.
    pub(crate) fn open_pull_review(&mut self, target: &crate::monitor::Monitor) {
        self.close_archives();
        self.close_machine_page();
        let machine: Arc<str> = Arc::from(target.machine());
        self.open_review(
            self.panes.command(),
            machine,
            target.root().to_owned(),
            Some(OpenReview::Pull(OpenPull {
                number: target.number(),
                scope: None,
                title: None,
                repository: Some(target.expected()),
                monitor: true,
            })),
        );
    }

    pub(crate) fn open_repository_review(&mut self, origin: PaneId, owner: &SessionKey) {
        if let Some(root) = self.repository_review_root(owner) {
            self.open_review(origin, Arc::clone(&owner.machine), root, None);
        }
    }

    /// Opens what is not staged where `owner` works, at `path` when one is
    /// named. False when that directory is not one Git can read from here.
    pub(crate) fn open_worktree_review(
        &mut self,
        origin: PaneId,
        owner: &SessionKey,
        path: Option<&str>,
    ) -> bool {
        let Some(root) = self.repository_review_root(owner) else {
            return false;
        };
        self.open_review(
            origin,
            Arc::clone(&owner.machine),
            root,
            Some(OpenReview::Worktree(
                WorktreeSide::Unstaged,
                path.map(str::to_owned),
            )),
        );
        true
    }

    pub(crate) fn repository_review_root(&self, owner: &SessionKey) -> Option<String> {
        let session = self.tabs.get(self.tabs.find(owner)?)?;
        let facts = &session.data.facts().facts;
        (facts.pod_workspace.is_none() && facts.cwd.starts_with('/')).then(|| facts.cwd.to_string())
    }

    /// The tab that reads exactly `pull`, on `machine` at `root`, when one is
    /// open. Opening a review reuses this identity instead of a second tab.
    pub(crate) fn pull_view(&self, machine: &str, root: &str, pull: &PullTarget) -> Option<u64> {
        self.views.iter().find_map(|view| {
            let Body::Review(review) = &view.body else {
                return None;
            };
            (review
                .pull_target()
                .is_some_and(|existing| existing.same_pull(pull))
                && review.machine.as_ref() == machine
                && review.root.as_str() == root)
                .then_some(view.serial)
        })
    }

    fn open_review(
        &mut self,
        origin: PaneId,
        machine: Arc<str>,
        root: String,
        open: Option<OpenReview>,
    ) {
        let commit = match &open {
            Some(OpenReview::Commit(open)) => Some(open.id.clone()),
            _ => None,
        };
        let worktree = match &open {
            Some(OpenReview::Worktree(side, _)) => Some(*side),
            _ => None,
        };
        let pull = match &open {
            Some(OpenReview::Pull(open)) => Some(open.target()),
            _ => None,
        };
        let existing = if let Some(target) = &pull {
            // a known repository that differs is another tab, so a refused
            // pull tab is not focused for a changed origin
            self.pull_view(&machine, &root, target)
        } else {
            self.views
                .iter()
                .find(|view| {
                    let Body::Review(review) = &view.body else {
                        return false;
                    };
                    if commit.is_some() || worktree.is_some() {
                        review.pull.is_none()
                            && review.commit == commit
                            && review.worktree == worktree
                            && review.machine == machine
                            && review.root == root
                    } else {
                        // the repository tab is not a pull request tab
                        review.pull.is_none()
                            && review.commit.is_none()
                            && review.worktree.is_none()
                            && review.picker.workspace == root
                            && (review.machine == machine || review.requested_machine == machine)
                    }
                })
                .map(|view| view.serial)
        };
        let file = match &open {
            Some(OpenReview::Worktree(_, file)) => file.clone(),
            _ => None,
        };
        let serial = existing.unwrap_or_else(|| {
            let owner = SessionKey::new(&machine, "");
            let mut review = Review::new(&self.cx, machine, root, commit);
            match open {
                Some(OpenReview::Commit(open)) => {
                    review.initial_file = open.file;
                    review.patch.split = open.split;
                }
                Some(OpenReview::Worktree(side, _)) => review.set_worktree(side),
                Some(OpenReview::Pull(open)) => {
                    review.set_pull(open.target(), open.scope, open.title, open.monitor);
                    review.resume_pull(&mut self.pull_drafts);
                }
                None => {}
            }
            self.push_view_in(origin, &owner, Body::Review(Box::new(review)))
        });
        if let Some(file) = file
            && let Some(review) = self.views.review_mut(serial)
        {
            review.read_file(file);
        }
        self.show_view(serial);
    }

    #[allow(clippy::too_many_lines)] // one frame declares the inbox or one pull tab
    pub(crate) fn review_page(
        &mut self,
        ui: &mut Ui,
        serial: u64,
        width: f32,
        clipboard: &mut FeedClipboard,
    ) {
        let focused =
            ui.presentation_visible() && self.command_resource() == Some(Resource::View(serial));
        let grab = focused && std::mem::take(&mut self.focus_view);
        let Some(view) = self
            .views
            .list
            .iter_mut()
            .find(|view| view.serial == serial)
        else {
            return;
        };
        let Body::Review(review) = &mut view.body else {
            return;
        };
        if !focused {
            review.picker.focus = PickerFocus::Keep;
        }
        review.sync_patch();
        let mut open = None;
        ui.scope(Id::new("review").with(serial), |ui| {
            let focus = pinned::KEYS;
            if grab {
                ui.focus(focus);
            }
            ui.reserve_with(
                focus,
                ev_ui::Role::List,
                ev_ui::Sizing::Fixed(0.0),
                ev_ui::Sizing::Fixed(0.0),
                ev_ui::FocusIndicator::Custom,
            );
            open = page::show(
                ui,
                &self.cx,
                &self.styles,
                &mut self.marks,
                review,
                width,
                clipboard,
            );
        });
        if ui.presentation_visible() {
            if review.pull.is_some() {
                let next = |review: &mut Review, write: bool| {
                    let ticket = review.ticket + 1;
                    let pull = review.pull.as_mut()?;
                    let request = if write {
                        pull.write(ticket)
                    } else {
                        pull.request(&review.root, ticket)
                    }?;
                    review.ticket = ticket;
                    Some((ticket, request))
                };
                // a write has its own lane: it never waits for a read
                for (ticket, request) in [next(review, true), next(review, false)]
                    .into_iter()
                    .flatten()
                {
                    let inbox = Arc::clone(&self.inbox);
                    let waker = self.cx.waker.clone();
                    self.wiring.hub().github_pulls(
                        Arc::clone(&review.machine),
                        request,
                        move |answer| {
                            // the bodies are derived here, beside the decode:
                            // the frame that adopts them only draws
                            let answer = PullsAnswer::prepare(answer);
                            inbox.push(Mail::Pulls(serial, ticket, Box::new(answer)), &waker);
                        },
                    );
                }
            } else {
                let live = review.live_queries(ui);
                let machine = Arc::clone(&review.machine);
                for (ticket, query) in std::iter::from_fn(|| review.next(ui)).chain(live) {
                    let inbox = Arc::clone(&self.inbox);
                    let waker = self.cx.waker.clone();
                    self.wiring
                        .hub()
                        .git_review(Arc::clone(&machine), query, move |answer| {
                            inbox.push(
                                Mail::Review(serial, ticket, answer.map(Received::from_shared)),
                                &waker,
                            );
                        });
                }
                if review.mode == Mode::Pulls
                    && !review.stacked()
                    && review.repo.is_some()
                    && review.picker.requested.is_none()
                {
                    let ticket = review.ticket + 1;
                    if let Some(request) = review.pulls.request(ui, &review.root, ticket) {
                        review.ticket = ticket;
                        let inbox = Arc::clone(&self.inbox);
                        let waker = self.cx.waker.clone();
                        self.wiring.hub().github_pulls(
                            Arc::clone(&review.machine),
                            request,
                            move |answer| {
                                // the bodies are derived here, beside the
                                // decode: the frame that adopts them only draws
                                let answer = PullsAnswer::prepare(answer);
                                inbox.push(Mail::Pulls(serial, ticket, Box::new(answer)), &waker);
                            },
                        );
                    }
                }
            }
        }
        if let Some((scope, number)) = review.pull.as_mut().and_then(pull::Pull::take_start) {
            self.stage_pull_session(scope, number);
            return;
        }
        if let Some(open) = open
            && let Some(origin) = self.panes.placement(Resource::View(serial))
        {
            let machine = Arc::clone(&review.machine);
            let root = review.root.clone();
            self.open_review(origin, machine, root, Some(open));
        }
    }

    pub(crate) fn pulls_answer(
        &mut self,
        ui: &mut Ui,
        serial: u64,
        ticket: u64,
        answer: PullsAnswer,
    ) {
        let mut accepted = false;
        let mut relabelled = false;
        if let Some(view) = self
            .views
            .list
            .iter_mut()
            .find(|view| view.serial == serial)
            && let Body::Review(review) = &mut view.body
        {
            if let Some(pull) = review.pull.as_mut() {
                accepted = pull.answer(ticket, answer);
                let label = pull.label();
                if review.label != label {
                    review.label = label;
                    relabelled = true;
                }
            } else {
                review.pulls.answer(ui.now(), ticket, answer);
                accepted = true;
            }
        }
        if accepted {
            ui.request_frame();
        }
        if relabelled {
            self.tabs_dirty = true;
        }
    }

    pub(crate) fn review_answer(
        &mut self,
        ui: &mut Ui,
        serial: u64,
        ticket: u64,
        answer: Result<Received, RequestError>,
    ) {
        let Some(view) = self
            .views
            .list
            .iter_mut()
            .find(|view| view.serial == serial)
        else {
            return;
        };
        let Body::Review(review) = &mut view.body else {
            return;
        };
        if review.pull.is_some() {
            return;
        }
        let discovering = matches!(answer, Ok(Received::Answer(Answer::Repository(_))))
            && (review.pending.as_ref().is_some_and(|(active, request)| {
                *active == ticket && request.operation == Operation::Discover
            }) || (review.picker.pending == Some(ticket) && review.picker.requested.is_some()));
        let previous_machine = Arc::clone(&review.machine);
        if !review.answer(ui.now(), ticket, answer) {
            return;
        }
        if discovering || previous_machine != review.machine {
            let machine = Arc::clone(&review.machine);
            let workspace = review.picker.workspace.clone();
            let existing = self
                .views
                .iter()
                .find(|view| {
                    view.serial != serial
                        && matches!(
                            &view.body,
                            Body::Review(review) if review.pull.is_none()
                                && !review.stacked()
                                && review.machine == machine && review.picker.workspace == workspace
                        )
                })
                .map(|view| view.serial);
            if let Some(existing) = existing {
                let focus = self.command_resource() == Some(Resource::View(serial));
                self.close_view(serial);
                if focus {
                    self.show_view(existing);
                }
            } else {
                self.claim_resource(Resource::View(serial));
                self.tabs_changed();
            }
        }
        ui.request_frame();
    }

    pub(crate) fn layout_review(&mut self, cx: &mut ev_ui::LogicalLayoutCx<'_>) {
        let review = self
            .views
            .list
            .iter_mut()
            .find_map(|view| match &mut view.body {
                Body::Review(review)
                    if review
                        .reader
                        .as_ref()
                        .is_some_and(|reader| reader.owns(cx.id())) =>
                {
                    Some(review)
                }
                _ => None,
            });
        if let Some(review) = review
            && let Some(reader) = &mut review.reader
        {
            reader.layout(cx, &mut review.diff);
        } else {
            // tab actions can close a view after declaration in this frame.
            cx.discard();
        }
    }

    pub(crate) fn paint_review(&mut self, cx: &mut PaintCx, serial: u64) -> bool {
        let Some(view) = self
            .views
            .list
            .iter_mut()
            .find(|view| view.serial == serial)
        else {
            return false;
        };
        let Body::Review(review) = &mut view.body else {
            return false;
        };
        review.graph.paint(cx);
        if let Some(reader) = &mut review.reader
            && reader.declared()
        {
            reader.paint(cx, &mut review.diff);
        } else {
            review.diff.view.paint(cx);
        }
        if review.needs_visible_patch() {
            cx.request_frame();
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picking_a_file_cancels_a_jump_to_a_missing_file() {
        let changed = |path: &str| WorktreeFile {
            group: ChangeGroup::Unstaged,
            file: File {
                path: path.into(),
                status: ev_protocol::git_review::FileStatus::Modified,
                added: 1,
                removed: 0,
                binary: false,
                unreadable_path: false,
                mode: None,
            },
        };
        let shaper: Arc<dyn ev_draw::text::Shaper> = Arc::new(ev_draw::text::FixedShaper);
        let atlas = ev_draw::atlas::Atlas::default();
        let arena =
            ev_draw::arena::Arena::new(Arc::new(ev_draw::arena::HeapBlocks::new()), 1 << 16);
        let context = Context {
            pool: Arc::new(ev_ui::surface::Pool::inline(
                Arc::clone(&shaper),
                atlas.clone(),
                arena.clone(),
            )),
            shaper,
            shapes: Arc::new(ev_draw::text::ShapeCache::new(0)),
            atlas,
            arena,
            scale: 1.0,
            waker: ev_host::Waker::new(Arc::default(), Arc::new(|| {})),
            appearance: ev_host::Appearance::Dark,
        };
        let mut review = Review::new(&context, "fixture".into(), "/w".into(), None);
        review.worktree = Some(WorktreeSide::Unstaged);
        review.accept_worktree(Time::default(), &[changed("a"), changed("b")]);
        review.read_file("c".into());
        review.pick_file(1);
        assert_eq!(review.patch.jump, Some(1));

        review.accept_worktree(Time::default(), &[changed("a"), changed("b"), changed("c")]);
        assert_ne!(
            review.patch.jump,
            Some(2),
            "the old file request was superseded"
        );
    }
}
