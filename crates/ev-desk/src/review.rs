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

mod diff;
pub(crate) mod gallery;
mod graph;
mod page;
mod repository_picker;

use repository_picker::RepositoryPicker;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Mode {
    #[default]
    Compare,
    History,
    Walk,
}

#[derive(Default)]
struct History {
    commits: Vec<Commit>,
    next: Option<usize>,
    total: Option<usize>,
    loaded: bool,
    selected: usize,
}

#[derive(Default)]
struct Patch {
    trees: Option<Trees>,
    files: Option<Vec<File>>,
    totals: (u64, u64),
    selected: usize,
    detail: bool,
    answer: Option<diff::PreparedPatch>,
    patches: BTreeMap<usize, diff::PreparedPatch>,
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
    Patch(diff::PreparedPatch),
}

impl Received {
    fn from_shared(answer: Arc<Answer>) -> Self {
        if let Answer::Patch(patch) = &*answer {
            Self::Patch(diff::PreparedPatch::new(patch))
        } else {
            Self::Answer(Arc::unwrap_or_clone(answer))
        }
    }
}

struct OpenCommit {
    id: String,
    file: Option<String>,
    split: bool,
}

#[allow(clippy::struct_excessive_bools)] // independent control, fetch and presentation state
pub struct Review {
    pub(crate) label: String,
    pub(crate) machine: Arc<str>,
    pub(crate) root: String,
    pub(crate) commit: Option<String>,
    opened_as: (Arc<str>, String),
    picker: RepositoryPicker,
    initial_file: Option<String>,
    repo: Option<Repository>,
    initialized: bool,
    pinned: Option<Commit>,
    base: Option<String>,
    head: String,
    mode: Mode,
    history: History,
    walk: History,
    search: TextFieldState,
    search_after: Option<ev_host::Time>,
    history_reset_scroll: bool,
    graph: graph::Graph,
    ref_query: TextFieldState,
    ref_picker: Option<bool>,
    ref_grab: bool,
    message_open: bool,
    patch: Patch,
    diff: diff::Diff,
    diff_dirty: bool,
    reset_diff: bool,
    drawn_split: bool,
    ticket: u64,
    pending: Option<Operation>,
    error: Option<String>,
    more: bool,
}

impl Review {
    pub(crate) fn new(
        cx: &Context,
        machine: Arc<str>,
        root: String,
        commit: Option<String>,
    ) -> Self {
        Self {
            label: commit
                .as_deref()
                .map_or_else(|| "Changes".to_owned(), short_id),
            opened_as: (Arc::clone(&machine), root.clone()),
            picker: RepositoryPicker::new(root.clone()),
            machine,
            root,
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
            search: TextFieldState::new(),
            search_after: None,
            history_reset_scroll: false,
            graph: graph::Graph::default(),
            ref_query: TextFieldState::new(),
            ref_picker: None,
            ref_grab: false,
            message_open: false,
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
        if self.picker.workspace != workspace {
            if self.picker.requested.is_some() || matches!(self.pending, Some(Operation::Checkouts))
            {
                self.pending = None;
            }
            self.picker = RepositoryPicker::new(workspace.to_owned());
        }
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
            return self.pinned.as_ref();
        }
        let history = match self.mode {
            Mode::Compare => return None,
            Mode::History => &self.history,
            Mode::Walk => &self.walk,
        };
        history.commits.get(history.selected)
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
            self.message_open = false;
            self.reset_diff = true;
            self.diff_dirty = true;
        }
    }

    fn next(&mut self, ui: &mut Ui) -> Option<Query> {
        if self.pending.is_some() {
            return None;
        }
        let (root, operation) = if let Some(directory) = &self.picker.requested {
            (directory.clone(), Operation::Discover)
        } else if self.picker.open && self.picker.checkouts.is_none() {
            (self.picker.workspace.clone(), Operation::Checkouts)
        } else {
            let operation = self.review_operation(ui)?;
            (self.root.clone(), operation)
        };
        self.sync_patch();
        self.ticket += 1;
        if operation != Operation::Checkouts {
            self.more = false;
        }
        self.pending = Some(operation.clone());
        Some(Query { root, operation })
    }

    fn review_operation(&mut self, ui: &mut Ui) -> Option<Operation> {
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
                Some(Operation::Commit { id: commit.clone() })
            } else {
                self.patch_request()
            }
        } else if let Some(repo) = &self.repo {
            match self.mode {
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
                        Some(Operation::History {
                            scope: HistoryScope::Tips {
                                commits,
                                search: self.search.text().trim().to_owned(),
                            },
                            offset: self.history.next.unwrap_or_default(),
                        })
                    }
                }
                Mode::Walk if !self.walk.loaded || self.more => {
                    let trees = self.trees()?;
                    if self.walk.loaded && self.walk.next.is_none() {
                        None
                    } else {
                        Some(Operation::History {
                            scope: HistoryScope::Range {
                                base: trees.base?,
                                head: trees.head,
                            },
                            offset: self.walk.next.unwrap_or_default(),
                        })
                    }
                }
                _ => self.patch_request(),
            }
        } else {
            Some(Operation::Discover)
        }
    }

    fn patch_request(&self) -> Option<Operation> {
        let trees = self.target()?;
        if self.patch.trees.as_ref() != Some(&trees) || self.patch.files.is_none() {
            return Some(Operation::Files { trees });
        }
        if self.mode == Mode::History {
            return None;
        }
        let files = self.patch.files.as_ref()?;
        let index = if self.stacked() {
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
        (previewable(file) && !self.patch.patches.contains_key(&index)).then(|| Operation::Patch {
            trees,
            path: file.path.clone(),
        })
    }

    fn stacked(&self) -> bool {
        self.commit.is_some() || self.mode == Mode::Walk
    }

    fn answer(&mut self, ticket: u64, answer: Result<Received, RequestError>) -> bool {
        if ticket != self.ticket {
            return false;
        }
        let Some(operation) = self.pending.take() else {
            return false;
        };
        if operation == Operation::Checkouts {
            self.picker.checkouts = Some(match answer {
                Ok(Received::Answer(Answer::Checkouts(checkouts))) => Ok(checkouts),
                _ => Err(()),
            });
            return true;
        }
        let choosing = operation == Operation::Discover && self.picker.requested.take().is_some();
        let answer = match answer {
            Ok(answer) => answer,
            Err(error) => {
                if choosing {
                    self.picker.error = Some(error.to_string());
                    return true;
                }
                if operation == Operation::Discover && !self.initialized {
                    self.picker.open = true;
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
                if choosing {
                    self.picker.open = false;
                    self.error = None;
                    if repo.root != self.root {
                        self.reset_repository();
                    }
                }
                self.root.clone_from(&repo.root);
                if !repo.machine.is_empty() {
                    self.machine = Arc::from(repo.machine.as_str());
                }
                let branch = [
                    "refs/heads/main",
                    "refs/remotes/origin/main",
                    "refs/heads/master",
                ]
                .into_iter()
                .find(|name| repo.refs.iter().any(|r| r.name == *name));
                if !self.initialized {
                    self.base = branch.map(str::to_owned).or_else(|| repo.branch.clone());
                    self.initialized = true;
                }
                self.repo = Some(repo);
            }
            (Received::Answer(Answer::History(page)), Operation::History { scope, .. }) => {
                let history = match scope {
                    HistoryScope::Tips { .. } => &mut self.history,
                    HistoryScope::Range { .. } => &mut self.walk,
                };
                history.loaded = true;
                history.next = page.next;
                history.total = page.total;
                history.commits.extend(page.commits);
                if matches!(scope, HistoryScope::Tips { search, .. } if search.is_empty()) {
                    self.graph.rebuild(&self.history.commits);
                }
            }
            (Received::Answer(Answer::Commit(commit)), Operation::Commit { .. }) => {
                self.label = format!("{} · {}", short_id(&commit.id), commit.subject);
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
                self.patch.files = Some(files);
            }
            (Received::Patch(patch), Operation::Patch { path, .. }) => {
                if self.stacked() {
                    if let Some(index) = self.patch.files.as_ref().and_then(|files| {
                        files
                            .iter()
                            .position(|file| !file.unreadable_path && file.path == path)
                    }) {
                        self.patch.patches.insert(index, patch);
                    }
                } else {
                    self.patch.answer = Some(patch);
                }
                self.diff_dirty = true;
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

    fn search_changed(&mut self, ui: &mut Ui, submit: bool) {
        self.search_after = (!submit).then(|| ui.input().time + Duration::from_millis(180));
        self.history = History::default();
        self.history_reset_scroll = true;
        self.invalidate();
        self.sync_patch();
        ui.request_frame();
    }

    fn mode(&mut self, mode: Mode) {
        if self.mode != mode {
            self.mode = mode;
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
        self.invalidate();
        self.repo = None;
        self.history = History::default();
        self.history_reset_scroll = true;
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
}

fn previewable(file: &File) -> bool {
    !file.binary && !file.unreadable_path
}

fn short_id(id: &str) -> String {
    id.chars().take(7).collect()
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
            let existing = self
                .views
                .iter()
                .find(|view| {
                    matches!(&view.body, Body::Review(review)
                    if review.commit.is_none() && review.machine == owner.machine
                        && review.picker.workspace == root)
                })
                .map(|view| view.serial);
            if let Some(serial) = existing {
                self.show_view(serial);
                return;
            }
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
                matches!(&view.body,
                    Body::Review(review) if review.commit == commit
                        && ((review.machine == machine && review.root == root)
                            || (review.repo.is_none() && review.opened_as.0 == machine && review.opened_as.1 == root))
                )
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
        let grab = ui.presentation_visible()
            && self.command_resource() == Some(Resource::View(serial))
            && std::mem::take(&mut self.focus_view);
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
        review.sync_patch();
        let mut open = None;
        ui.scope(Id::new("review").with(serial), |ui| {
            let focus = Id::new("review-keys");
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
            open = page::show(ui, &self.styles, &mut self.marks, review, width, clipboard);
        });
        if ui.presentation_visible()
            && let Some(query) = review.next(ui)
        {
            let inbox = Arc::clone(&self.inbox);
            let waker = self.cx.waker.clone();
            let ticket = review.ticket;
            self.wiring
                .hub()
                .git_review(Arc::clone(&review.machine), query, move |answer| {
                    inbox.push(
                        Mail::Review(serial, ticket, answer.map(Received::from_shared)),
                        &waker,
                    );
                });
        }
        if let Some(open) = open
            && let Some(origin) = self.panes.placement(Resource::View(serial))
        {
            let machine = Arc::clone(&review.machine);
            let root = review.root.clone();
            self.open_review(origin, machine, root, Some(open));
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
        let discovering = matches!(
            (&review.pending, &answer),
            (
                Some(Operation::Discover),
                Ok(Received::Answer(Answer::Repository(_)))
            )
        );
        if !review.answer(ticket, answer) {
            return;
        }
        if discovering && review.repo.is_some() {
            let (machine, root) = (Arc::clone(&review.machine), review.root.clone());
            let workspace = review.picker.workspace.clone();
            let existing = self
                .views
                .iter()
                .find(|view| {
                    view.serial != serial
                        && matches!(
                            &view.body,
                            Body::Review(review) if review.commit.is_none()
                                && review.machine == machine && review.root == root
                        )
                })
                .map(|view| view.serial);
            if let Some(existing) = existing {
                let focus = self.command_resource() == Some(Resource::View(serial));
                self.close_view(serial);
                if focus {
                    if let Some(view) = self
                        .views
                        .list
                        .iter_mut()
                        .find(|view| view.serial == existing)
                        && let Body::Review(review) = &mut view.body
                    {
                        review.restore_workspace(&workspace);
                    }
                    self.tabs_changed();
                    self.show_view(existing);
                }
            } else {
                self.claim_resource(Resource::View(serial));
                self.tabs_changed();
            }
        }
        ui.request_frame();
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
        review.diff.view.paint(cx);
        if review.stacked()
            && review.pending.is_none()
            && review.error.is_none()
            && review
                .diff
                .waiting()
                .is_some_and(|index| !review.patch.patches.contains_key(&index))
        {
            cx.request_frame();
        }
        true
    }
}
