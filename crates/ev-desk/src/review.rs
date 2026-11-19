//! Repository review owns its refs and reading position independently of the conversation.

use std::sync::Arc;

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
mod page;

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
    loaded: bool,
    selected: usize,
}

#[derive(Default)]
struct Patch {
    trees: Option<Trees>,
    files: Option<Vec<File>>,
    selected: usize,
    detail: bool,
    answer: Option<Arc<Answer>>,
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

struct OpenCommit {
    id: String,
    file: Option<String>,
    split: bool,
}

pub struct Review {
    pub(crate) label: String,
    pub(crate) machine: Arc<str>,
    pub(crate) root: String,
    pub(crate) commit: Option<String>,
    opened_as: (Arc<str>, String),
    initial_file: Option<String>,
    repo: Option<Repository>,
    pinned: Option<Commit>,
    base: Option<String>,
    head: String,
    mode: Mode,
    history: History,
    walk: History,
    search: TextFieldState,
    ref_query: TextFieldState,
    ref_picker: Option<bool>,
    patch: Patch,
    diff: diff::Diff,
    diff_dirty: bool,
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
            machine,
            root,
            commit,
            initial_file: None,
            repo: None,
            pinned: None,
            base: None,
            head: String::new(),
            mode: Mode::Compare,
            history: History::default(),
            walk: History::default(),
            search: TextFieldState::new(),
            ref_query: TextFieldState::new(),
            ref_picker: None,
            patch: Patch::default(),
            diff: diff::Diff::new(cx),
            diff_dirty: true,
            drawn_split: false,
            ticket: 0,
            pending: None,
            error: None,
            more: false,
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
            self.diff_dirty = true;
        }
    }

    fn next(&mut self) -> Option<Query> {
        if self.pending.is_some() || self.error.is_some() {
            return None;
        }
        let operation = if let Some(commit) = self.commit.clone() {
            if self.pinned.is_none() {
                Some(Operation::Commit { id: commit })
            } else {
                self.patch_request()
            }
        } else if let Some(repo) = &self.repo {
            match self.mode {
                Mode::History if !self.history.loaded || self.more => {
                    let mut commits: Vec<_> = repo.refs.iter().map(|r| r.commit.clone()).collect();
                    commits.extend(repo.head.clone());
                    commits.sort_unstable();
                    commits.dedup();
                    if self.history.loaded && self.history.next.is_none() {
                        None
                    } else {
                        Some(Operation::History {
                            scope: HistoryScope::Tips { commits },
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
        }?;
        self.sync_patch();
        self.ticket += 1;
        self.more = false;
        self.pending = Some(operation.clone());
        Some(Query {
            root: self.root.clone(),
            operation,
        })
    }

    fn patch_request(&self) -> Option<Operation> {
        let trees = self.target()?;
        if self.patch.trees.as_ref() != Some(&trees) || self.patch.files.is_none() {
            return Some(Operation::Files { trees });
        }
        if self.mode == Mode::History || self.patch.answer.is_some() {
            return None;
        }
        let file = self.patch.files.as_ref()?.get(self.patch.selected)?;
        (!file.binary).then(|| Operation::Patch {
            trees,
            path: file.path.clone(),
        })
    }

    fn answer(&mut self, ticket: u64, answer: Result<Arc<Answer>, RequestError>) -> bool {
        if ticket != self.ticket {
            return false;
        }
        let Some(operation) = self.pending.take() else {
            return false;
        };
        let answer = match answer {
            Ok(answer) => answer,
            Err(error) => {
                self.error = Some(error.to_string());
                return true;
            }
        };
        match (&*answer, operation) {
            (Answer::Repository(repo), Operation::Discover) => {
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
                self.base = branch.map(str::to_owned).or_else(|| repo.branch.clone());
                self.repo = Some(repo.clone());
            }
            (Answer::History(page), Operation::History { scope, .. }) => {
                let history = match scope {
                    HistoryScope::Tips { .. } => &mut self.history,
                    HistoryScope::Range { .. } => &mut self.walk,
                };
                history.loaded = true;
                history.next = page.next;
                history.commits.extend(page.commits.iter().cloned());
            }
            (Answer::Commit(commit), Operation::Commit { .. }) => {
                self.label = format!("{} · {}", short_id(&commit.id), commit.subject);
                self.pinned = Some(commit.clone());
            }
            (Answer::Files(files), Operation::Files { .. }) => {
                if let Some(path) = self.initial_file.take()
                    && let Some(index) = files.iter().position(|file| file.path == path)
                {
                    self.patch.selected = index;
                }
                self.patch.files = Some(files.clone());
            }
            (Answer::Patch(_), Operation::Patch { .. }) => {
                self.patch.answer = Some(answer);
                self.diff_dirty = true;
            }
            _ => self.error = Some("The server returned a different review result.".to_owned()),
        }
        self.sync_patch();
        true
    }

    fn mode(&mut self, mode: Mode) {
        if self.mode != mode {
            self.mode = mode;
            self.ref_picker = None;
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
        if self.patch.selected != index {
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
        self.walk = History::default();
        self.sync_patch();
    }
}

fn short_id(id: &str) -> String {
    id.chars().take(7).collect()
}

impl Desk {
    pub(crate) fn open_local_review(&mut self, root: String) {
        self.open_review(self.panes.command(), Arc::from(""), root, None);
    }

    pub(crate) fn open_repository_review(&mut self, origin: PaneId, owner: &SessionKey) {
        let root = self.session_root(owner);
        if root.starts_with('/') {
            self.open_review(origin, Arc::clone(&owner.machine), root.to_string(), None);
        }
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
                            || (review.opened_as.0 == machine && review.opened_as.1 == root))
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
            open = page::show(ui, &self.styles, &mut self.marks, review, width, clipboard);
        });
        if let Some(query) = review.next() {
            let inbox = Arc::clone(&self.inbox);
            let waker = self.cx.waker.clone();
            let ticket = review.ticket;
            self.wiring
                .hub()
                .git_review(Arc::clone(&review.machine), query, move |answer| {
                    inbox.push(Mail::Review(serial, ticket, answer), &waker);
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
        answer: Result<Arc<Answer>, RequestError>,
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
        let discovering = matches!(review.pending, Some(Operation::Discover));
        if !review.answer(ticket, answer) {
            return;
        }
        if discovering && review.repo.is_some() {
            let (machine, root) = (Arc::clone(&review.machine), review.root.clone());
            let existing = self
                .views
                .iter()
                .find(|view| {
                    view.serial != serial
                        && matches!(
                            &view.body,
                            Body::Review(review) if review.repo.is_some() && review.commit.is_none()
                                && review.machine == machine && review.root == root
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
        review.diff.view.paint(cx);
        true
    }
}
