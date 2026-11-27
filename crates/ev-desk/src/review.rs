//! Repository review owns its refs and reading position independently of the conversation.

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use ev_live::{RequestError, SessionKey};
use ev_protocol::git_review::{
    Answer, Commit, File, HistoryScope, Operation, Query, Repository, Trees,
};
use ev_ui::{Context, Id, PaintCx, TextFieldState, Ui};

use crate::{
    app::Desk,
    feed::copy::FeedClipboard,
    panes::{PaneId, Resource},
    views::Body,
    wiring::Mail,
};

mod body;
mod diff;
pub(crate) mod gallery;
mod graph;
mod page;
mod pinned;
mod pulls;
mod repository_picker;
#[cfg(feature = "perf")]
pub(crate) mod stack_perf;

use repository_picker::{Focus as PickerFocus, RepositoryPicker};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Mode {
    #[default]
    Compare,
    History,
    Walk,
    Pulls,
}

#[derive(Default)]
struct History {
    commits: Vec<body::PreparedCommit>,
    next: Option<usize>,
    total: Option<usize>,
    loaded: bool,
    selected: usize,
}

impl History {
    fn append(
        &mut self,
        commits: Vec<body::PreparedCommit>,
        next: Option<usize>,
        total: Option<usize>,
    ) {
        self.commits.extend(commits);
        self.next = next;
        self.total = total;
        self.loaded = true;
    }
}

type StackPatches = BTreeMap<usize, diff::PreparedPatch>;

#[derive(Default)]
// view mode, focus and picker visibility are independent
#[allow(clippy::struct_excessive_bools)]
struct Patch {
    trees: Option<Trees>,
    files: Option<Arc<[File]>>,
    totals: (u64, u64),
    selected: usize,
    detail: bool,
    focus_file: bool,
    answer: Option<diff::PreparedPatch>,
    patches: StackPatches,
    changed_group: Option<usize>,
    jump: Option<usize>,
    file_picker: bool,
    split: bool,
}

impl Patch {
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

struct OpenCommit {
    id: String,
    file: Option<String>,
    split: bool,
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

struct StackRoute {
    files: Arc<[File]>,
    index: usize,
}

impl StackRoute {
    fn matches(
        &self,
        current: &Patch,
        trees: &Trees,
        path: &str,
        compare_path: impl FnOnce(),
    ) -> bool {
        current.trees.as_ref() == Some(trees)
            && current
                .files
                .as_ref()
                .is_some_and(|files| Arc::ptr_eq(files, &self.files))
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
    requested_machine: Arc<str>,
    picker: RepositoryPicker,
    initial_file: Option<String>,
    repo: Option<Repository>,
    initialized: bool,
    pinned: Option<body::PreparedCommit>,
    reader: Option<Box<pinned::Reader>>,
    reader_generation: u64,
    base: Option<String>,
    head: String,
    mode: Mode,
    history: History,
    walk: History,
    pulls: pulls::Pulls,
    search: TextFieldState,
    search_after: Option<ev_host::Time>,
    history_reset_scroll: bool,
    graph: graph::Graph,
    ref_query: TextFieldState,
    ref_picker: Option<bool>,
    ref_grab: bool,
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
            base: None,
            head: String::new(),
            mode: Mode::Compare,
            history: History::default(),
            walk: History::default(),
            pulls: pulls::Pulls::default(),
            search: TextFieldState::new(),
            search_after: None,
            history_reset_scroll: false,
            graph: graph::Graph::default(),
            ref_query: TextFieldState::new(),
            ref_picker: None,
            ref_grab: false,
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
        (self.commit.is_none() && self.picker.workspace != self.root)
            .then_some(self.picker.workspace.as_str())
    }

    pub(crate) fn restore_workspace(&mut self, workspace: &str) {
        workspace.clone_into(&mut self.picker.workspace);
    }

    fn resolve(&self, name: &str) -> Option<&str> {
        let repo = self.repo.as_ref()?;
        if name.is_empty() {
            return repo.head.as_deref();
        }
        repo.refs
            .iter()
            .find(|reference| reference.name == name)
            .map(|reference| reference.commit.as_str())
    }

    fn trees(&self) -> Option<Trees> {
        Some(Trees {
            base: Some(self.resolve(self.base.as_deref()?)?.to_owned()),
            head: self.resolve(&self.head)?.to_owned(),
        })
    }

    fn context(&self) -> Option<&Commit> {
        if self.commit.is_some() {
            return self.pinned.as_ref().map(|commit| &commit.meta);
        }
        match self.mode {
            Mode::Compare | Mode::Pulls => None,
            Mode::History => self
                .history
                .commits
                .get(self.history.selected)
                .map(|commit| &commit.meta),
            Mode::Walk => self
                .walk
                .commits
                .get(self.walk.selected)
                .map(|commit| &commit.meta),
        }
    }

    fn target(&self) -> Option<Trees> {
        if self.commit.is_none() && self.mode == Mode::Compare {
            self.trees()
        } else {
            self.context().map(Commit::trees)
        }
    }

    fn invalidate(&mut self) {
        self.pending = None;
        self.error = None;
        self.more = false;
    }

    fn sync_patch(&mut self) {
        let trees = self.target();
        if self.patch.trees != trees {
            self.invalidate();
            self.patch.clear(trees);
            self.reset_diff = true;
            self.diff_dirty = true;
        }
    }

    fn next(&mut self, ui: &mut Ui) -> Option<(u64, Query)> {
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
        self.more = false;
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
        } else if let Some(repo) = &self.repo {
            match self.mode {
                Mode::Pulls => None,
                Mode::History if !self.history.loaded || self.more => {
                    let mut commits: Vec<_> = repo
                        .refs
                        .iter()
                        .filter(|r| !r.name.starts_with("refs/tags/"))
                        .map(|r| r.commit.clone())
                        .collect();
                    commits.extend(repo.head.clone());
                    commits.sort_unstable();
                    commits.dedup();
                    if self.history.loaded && self.history.next.is_none() {
                        None
                    } else {
                        Some(
                            Operation::History {
                                scope: HistoryScope::Tips {
                                    commits,
                                    search: self.search.text().trim().to_owned(),
                                },
                                offset: self.history.next.unwrap_or_default(),
                            }
                            .into(),
                        )
                    }
                }
                Mode::Walk if !self.walk.loaded || self.more => {
                    let trees = self.trees()?;
                    if self.walk.loaded && self.walk.next.is_none() {
                        None
                    } else {
                        Some(
                            Operation::History {
                                scope: HistoryScope::Range {
                                    base: trees.base?,
                                    head: trees.head,
                                },
                                offset: self.walk.next.unwrap_or_default(),
                            }
                            .into(),
                        )
                    }
                }
                _ => self.patch_request(),
            }
        } else {
            Some(Operation::Discover.into())
        }
    }

    fn patch_request(&self) -> Option<ReviewRequest> {
        let trees = self.target()?;
        if self.patch.trees.as_ref() != Some(&trees) || self.patch.files.is_none() {
            return Some(Operation::Files { trees }.into());
        }
        if self.mode == Mode::History {
            return None;
        }
        let files = self.patch.files.as_ref()?;
        let stacked = self.stacked();
        let index = if stacked {
            let selected = self.patch.jump.unwrap_or(self.patch.selected);
            if previewable(files.get(selected)?) && !self.patch.patches.contains_key(&selected) {
                selected
            } else {
                self.diff.waiting()?
            }
        } else if self.patch.answer.is_none() {
            self.patch.selected
        } else {
            return None;
        };
        let file = files.get(index)?;
        (previewable(file) && !self.patch.patches.contains_key(&index)).then(|| ReviewRequest {
            operation: Operation::Patch {
                trees,
                path: file.path.clone(),
            },
            stack: stacked.then(|| StackRoute {
                files: Arc::clone(files),
                index,
            }),
        })
    }

    fn stacked(&self) -> bool {
        self.commit.is_some() || self.mode == Mode::Walk
    }

    fn adopt_stack(&mut self, split: bool, reset: bool, visit: impl FnMut()) {
        let files = self.patch.files.as_deref().expect("declared patch");
        let changed = self.patch.changed_group.take();
        self.diff
            .show_stack_observed(files, &self.patch.patches, split, reset, changed, visit);
        self.diff_dirty = false;
    }

    fn answer(&mut self, ticket: u64, answer: Result<Received, RequestError>) -> bool {
        self.answer_observed(ticket, answer, || {})
    }

    #[inline]
    fn answer_observed(
        &mut self,
        ticket: u64,
        answer: Result<Received, RequestError>,
        compare_path: impl FnOnce(),
    ) -> bool {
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
        let ReviewRequest { operation, stack } = request;
        let answer = match answer {
            Ok(answer) => answer,
            Err(error) => {
                if choosing {
                    self.picker.error = Some(error.to_string());
                    return true;
                }
                if operation == Operation::Discover && !self.initialized && self.picker.auto_prompt
                {
                    self.picker.open();
                }
                if matches!(operation, Operation::History { offset, .. } if offset > 0) {
                    self.more = true;
                }
                self.error = Some(error.to_string());
                return true;
            }
        };
        match (answer, operation) {
            (Received::Answer(Answer::Repository(repo)), Operation::Discover) => {
                self.accept_repository(repo, choosing);
            }
            (
                Received::History {
                    commits,
                    next,
                    total,
                },
                Operation::History { scope, .. },
            ) => match scope {
                HistoryScope::Tips { search, .. } => {
                    self.history.append(commits, next, total);
                    if search.is_empty() {
                        self.graph.rebuild(&self.history.commits);
                    }
                }
                HistoryScope::Range { .. } => self.walk.append(commits, next, total),
            },
            (Received::Commit(commit), Operation::Commit { .. }) => {
                self.label = format!("{} · {}", short_id(&commit.meta.id), commit.meta.subject);
                self.pinned = Some(commit);
            }
            (Received::Answer(Answer::Files(files)), Operation::Files { .. }) => {
                if let Some(path) = self.initial_file.take()
                    && let Some(index) = files
                        .iter()
                        .position(|file| !file.unreadable_path && file.path == path)
                {
                    self.patch.selected = index;
                    self.patch.jump = Some(index);
                }
                self.patch.totals = files.iter().fold((0_u64, 0_u64), |(a, r), file| {
                    (a.saturating_add(file.added), r.saturating_add(file.removed))
                });
                self.patch.files = Some(files.into());
            }
            (Received::Patch(patch), Operation::Patch { path, trees }) => {
                if !self.stacked() {
                    self.patch.answer = Some(patch);
                    self.diff_dirty = true;
                } else if let Some(route) =
                    stack.filter(|route| route.matches(&self.patch, &trees, &path, compare_path))
                {
                    self.patch.patches.insert(route.index, patch);
                    // once more than one change is pending, the next draw
                    // must reconcile the full map
                    self.patch.changed_group = (!self.diff_dirty).then_some(route.index);
                    self.diff_dirty = true;
                }
                // even a stale route consumed this ticket; request a frame
                // so the current list can dispatch its own request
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
        if !self.initialized {
            let branch = [
                "refs/heads/main",
                "refs/remotes/origin/main",
                "refs/heads/master",
            ]
            .into_iter()
            .find(|name| repo.refs.iter().any(|r| r.name == *name));
            self.base = branch.map(str::to_owned).or_else(|| repo.branch.clone());
            self.initialized = true;
        }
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
            self.ref_picker = None;
            // a stack and a single-file diff use separate prepared state
            // even when the selected commit has the comparison's endpoints
            self.patch.clear(None);
            self.diff_dirty = true;
            self.reset_diff = true;
            self.invalidate();
            self.sync_patch();
        }
    }

    fn select_ref(&mut self, base: bool, name: String) {
        if base {
            self.base = Some(name);
        } else {
            self.head = name;
        }
        self.ref_picker = None;
        self.reset_reader();
        self.walk = History::default();
        self.invalidate();
        self.sync_patch();
    }

    fn pick_file(&mut self, index: usize) {
        self.patch.detail = true;
        if self.stacked() {
            self.patch.selected = index;
            self.patch.jump = Some(index);
        } else if self.patch.selected != index {
            self.patch.selected = index;
            self.patch.answer = None;
            self.invalidate();
            self.diff_dirty = true;
        }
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
        self.history_reset_scroll = true;
        if self.commit.is_none() {
            self.reset_reader();
        }
        self.walk = History::default();
        self.sync_patch();
    }

    fn reset_repository(&mut self) {
        self.initialized = false;
        self.head.clear();
        self.search.set_text("");
        self.search_after = None;
        self.ref_picker = None;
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
    !file.binary && !file.unreadable_path
}

fn short_id(id: &str) -> &str {
    id.char_indices().nth(7).map_or(id, |(end, _)| &id[..end])
}

impl Desk {
    pub(crate) fn open_local_review(&mut self, root: String) {
        self.close_archives();
        self.close_machine_page();
        self.close_project_page();
        self.open_review(self.panes.command(), Arc::from(""), root, None);
    }

    pub(crate) fn open_repository_review(&mut self, origin: PaneId, owner: &SessionKey) {
        if let Some(root) = self.repository_review_root(owner) {
            self.open_review(origin, Arc::clone(&owner.machine), root, None);
        }
    }

    pub(crate) fn repository_review_root(&self, owner: &SessionKey) -> Option<String> {
        let session = self.tabs.get(self.tabs.find(owner)?)?;
        let facts = &session.data.facts().facts;
        (facts.pod_workspace.is_none() && facts.cwd.starts_with('/')).then(|| facts.cwd.to_string())
    }

    fn open_review(
        &mut self,
        origin: PaneId,
        machine: Arc<str>,
        root: String,
        open: Option<OpenCommit>,
    ) {
        let commit = open.as_ref().map(|open| open.id.clone());
        let existing = self
            .views
            .iter()
            .find(|view| {
                matches!(&view.body, Body::Review(review) if review.commit == commit
                && if commit.is_some() {
                    review.machine == machine && review.root == root
                } else {
                    review.picker.workspace == root
                        && (review.machine == machine || review.requested_machine == machine)
                })
            })
            .map(|view| view.serial);
        let serial = existing.unwrap_or_else(|| {
            let owner = SessionKey::new(&machine, "");
            let mut review = Review::new(&self.cx, machine, root, commit);
            if let Some(open) = open {
                review.initial_file = open.file;
                review.patch.split = open.split;
            }
            self.push_view_in(origin, &owner, Body::Review(Box::new(review)))
        });
        self.show_view(serial);
    }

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
                ev_ui::NO_RING,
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
            while let Some((ticket, query)) = review.next(ui) {
                let inbox = Arc::clone(&self.inbox);
                let waker = self.cx.waker.clone();
                self.wiring
                    .hub()
                    .git_review(Arc::clone(&review.machine), query, move |answer| {
                        inbox.push(
                            Mail::Review(serial, ticket, answer.map(Received::from_shared)),
                            &waker,
                        );
                    });
            }
        }
        if review.mode == Mode::Pulls
            && ui.presentation_visible()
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
                        inbox.push(Mail::Pulls(serial, ticket, answer), &waker);
                    },
                );
            }
        }
        if let Some((scope, number)) = review.pulls.start.take() {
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
        answer: Result<Arc<ev_live::github_pulls::Reply>, RequestError>,
    ) {
        if let Some(view) = self
            .views
            .list
            .iter_mut()
            .find(|view| view.serial == serial)
            && let Body::Review(review) = &mut view.body
        {
            review.pulls.answer(ui.now(), ticket, answer);
            ui.request_frame();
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
        let discovering = matches!(answer, Ok(Received::Answer(Answer::Repository(_))))
            && (review.pending.as_ref().is_some_and(|(active, request)| {
                *active == ticket && request.operation == Operation::Discover
            }) || (review.picker.pending == Some(ticket) && review.picker.requested.is_some()));
        let previous_machine = Arc::clone(&review.machine);
        if !review.answer(ticket, answer) {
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
                            Body::Review(review) if review.commit.is_none()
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
