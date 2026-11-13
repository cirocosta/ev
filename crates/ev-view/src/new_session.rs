//! A retained prompt draft. Merely opening it never provisions server state.
use std::collections::{HashMap, HashSet};

use ev_client::{Client, Create, WorkProject};
use ev_gui::{
    App, Context, Entity, EventEmitter, FocusHandle, Subscription, Window, div, prelude::*, px,
};
use ev_protocol::{Input, VolumeInput};

use crate::{
    editor::{Editor, EditorEvent},
    icons::{self, Icon},
    page::Place,
    theme,
};

mod remote;
mod repositories;

/// How long the repository field rests before its remote is asked.
const BRANCH_LOOKUP_DELAY: std::time::Duration = std::time::Duration::from_millis(500);

#[derive(Clone)]
pub enum Reference {
    Project(WorkProject),
    Git {
        repository: String,
        branch: String,
        commit: String,
    },
    Folder(String),
    Directory(String),
}
impl Reference {
    fn label(&self) -> &str {
        match self {
            Self::Project(p) => &p.name,
            Self::Git { repository, .. } => repository
                .rsplit('/')
                .next()
                .unwrap_or(repository)
                .trim_end_matches(".git"),
            Self::Directory(path) => path,
            Self::Folder(path) => path.rsplit('/').next().unwrap_or(path),
        }
    }
    fn detail(&self) -> &str {
        match self {
            Self::Project(p) => p.description.as_deref().unwrap_or("Project"),
            Self::Git { repository, .. } => repository,
            Self::Directory(_) => "Uses your existing files directly",
            Self::Folder(path) => path,
        }
    }
    fn display_label(&self) -> String {
        match self {
            Self::Git {
                repository,
                branch,
                commit,
            } => {
                let pin = if commit.is_empty() {
                    String::new()
                } else {
                    format!(" · {}", &commit[..commit.len().min(8)])
                };
                format!("{} · {branch}{pin}", repositories::name(repository))
            }
            _ => self.label().to_owned(),
        }
    }

    fn token(&self) -> String {
        if let Self::Git {
            repository,
            branch,
            commit,
        } = self
        {
            let pin = if commit.is_empty() {
                String::new()
            } else {
                format!("#{}", &commit[..commit.len().min(8)])
            };
            return format!("repo:{}#{branch}{pin}", repositories::name(repository));
        }
        let kind = match self {
            Self::Project(_) => "project",
            Self::Git { .. } => "repo",
            Self::Directory(_) => "dir",
            Self::Folder(_) => "folder",
        };
        format!("{kind}:{}", self.label())
    }
}

#[derive(Clone, Copy)]
enum ContextAction {
    Folder,
    Directory,
    Git,
}
impl ContextAction {
    fn label(self) -> &'static str {
        match self {
            Self::Folder => "Copy a folder...",
            Self::Directory => "Use existing directory...",
            Self::Git => "Add repository...",
        }
    }
}

impl ContextAction {
    fn icon(self) -> Icon {
        match self {
            Self::Folder | Self::Directory => Icon::Folder,
            Self::Git => Icon::GitFork,
        }
    }
    fn detail(self) -> &'static str {
        match self {
            Self::Folder => "Make a separate working copy",
            Self::Directory => "Work directly in an existing directory",
            Self::Git => "Start with a fresh working copy",
        }
    }
}

#[derive(Clone)]
pub struct Submit {
    pub machine: String,
    pub client: Client,
    pub create: Create,
    pub inputs: Vec<VolumeInput>,
    pub first: Input,
    pub composer: Entity<crate::session::SessionView>,
    pub images: Vec<crate::session::initial::Image>,
}

enum Focus {
    None,
    Prompt,
    Next,
    Folder,
    Git,
    Directory,
    GitField(usize),
}

/// The Git copy form: an explicit endpoint, branch and optional commit.
struct GitForm {
    open: bool,
    repository: Entity<Editor>,
    branch: Entity<Editor>,
    commit: Entity<Editor>,
    error: Option<(usize, String)>,
    suggestions: bool,
    highlighted: usize,
    query: String,
    pin_open: bool,
    controls: [FocusHandle; 3],
    scroll: ev_gui::ScrollHandle,
    /// Asks the typed remote for its default branch; replaced on each edit.
    branch_lookup: Option<ev_gui::Task<()>>,
}

impl GitForm {
    fn new(cx: &mut App) -> Self {
        Self {
            open: false,
            error: None,
            suggestions: true,
            highlighted: 0,
            query: String::new(),
            pin_open: false,
            controls: std::array::from_fn(|_| cx.focus_handle().tab_stop(true)),
            scroll: ev_gui::ScrollHandle::new(),
            branch_lookup: None,
            repository: cx
                .new(|cx| Editor::new("Repository URL or SSH endpoint", cx).single_line()),
            branch: cx.new(|cx| Editor::new("Branch name", cx).single_line()),
            commit: cx.new(|cx| Editor::new("Full commit hash", cx).single_line()),
        }
    }

    fn editors(&self) -> [&Entity<Editor>; 3] {
        [&self.repository, &self.branch, &self.commit]
    }
}

struct DirectoryForm {
    open: bool,
    prefill_origin: Option<String>,
    path: Entity<Editor>,
    error: Option<String>,
}

pub struct NewSession {
    places: Vec<Place>,
    selected: usize,
    unavailable: Option<String>,
    editor: Entity<Editor>,
    session: Entity<crate::session::SessionView>,
    git: GitForm,
    directory: DirectoryForm,
    catalog: Vec<Reference>,
    repositories: Vec<repositories::Repository>,
    references: HashMap<String, Reference>,
    generation: u64,
    next_key: u64,
    highlighted: usize,
    query: Option<(std::ops::Range<usize>, String)>,
    dismissed: bool,
    loading: bool,
    error: Option<String>,
    focus: Focus,
    pending: bool,
    editing: Option<String>,
    picker_scroll: ev_gui::ScrollHandle,
    repository_scroll: ev_gui::ScrollHandle,
    page_scroll: ev_gui::ScrollHandle,
    form_focus: [FocusHandle; 2],
    picker_key_up: Option<String>,
    reveal_form: Option<FocusHandle>,
    _events: Vec<Subscription>,
}
impl EventEmitter<Submit> for NewSession {}

impl NewSession {
    pub fn new(places: Vec<Place>, cx: &mut Context<Self>) -> Self {
        let selected = places.iter().position(|p| p.local).unwrap_or(0);
        let (machine, client) = places.get(selected).map_or_else(
            || {
                (
                    String::new(),
                    Client::new(
                        ev_client::Endpoint::Socket("/dev/null/ev-empty-session.sock".into()),
                        "empty-session",
                    ),
                )
            },
            |place| (place.machine.clone(), place.client.clone()),
        );
        let session = cx.new(|cx| crate::session::SessionView::empty(machine, client, cx));
        let editor = session.read(cx).composer_editor();
        editor.update(cx, |e, _| e.set_tab_stop(true));
        let git = GitForm::new(cx);
        for field in git.editors() {
            field.update(cx, |editor, _| editor.set_tab_stop(true));
        }
        let directory = cx.new(|cx| {
            let mut editor = Editor::new("~/work/repository", cx).single_line();
            editor.set_tab_stop(true);
            editor
        });
        let mut events = vec![
            cx.observe(&editor, |this: &mut Self, _, cx| this.prompt_changed(cx)),
            cx.subscribe(
                &session,
                |this: &mut Self, _, event: &crate::session::initial::Event, cx| {
                    this.composer_event(&event.0, cx);
                },
            ),
        ];
        events.extend(Self::form_events(&git, &directory, cx));
        let mut this = Self {
            places,
            selected,
            unavailable: None,
            editor,
            session,
            git,
            directory: DirectoryForm {
                open: false,
                prefill_origin: None,
                path: directory,
                error: None,
            },
            catalog: Vec::new(),
            repositories: Vec::new(),
            references: HashMap::new(),
            generation: 0,
            next_key: 0,
            highlighted: 0,
            query: None,
            dismissed: false,
            loading: false,
            error: None,
            focus: Focus::Prompt,
            pending: false,
            editing: None,
            picker_scroll: ev_gui::ScrollHandle::new(),
            repository_scroll: ev_gui::ScrollHandle::new(),
            page_scroll: ev_gui::ScrollHandle::new(),
            form_focus: std::array::from_fn(|_| cx.focus_handle()),
            picker_key_up: None,
            reveal_form: None,
            _events: events,
        };
        this.load(cx);
        this
    }

    fn prompt_changed(&mut self, cx: &mut Context<Self>) {
        let query = self
            .editor
            .read(cx)
            .mention_query()
            .map(|(r, q)| (r, q.to_owned()));
        if query != self.query {
            self.query = query;
            self.dismissed = false;
            self.highlighted = 0;
        }
        let suggesting = self.picking(cx);
        self.editor
            .update(cx, |editor, _| editor.set_suggesting(suggesting));
        cx.notify();
    }

    fn composer_event(&mut self, event: &EditorEvent, cx: &mut Context<Self>) {
        match event {
            EditorEvent::Send | EditorEvent::Queue | EditorEvent::Complete if self.picking(cx) => {
                self.choose(cx);
            }
            EditorEvent::Send | EditorEvent::Queue => self.submit(cx),
            EditorEvent::Complete => {
                self.focus = Focus::Next;
                cx.notify();
            }
            EditorEvent::Move(delta) if self.picking(cx) => {
                let count = self.choice_count(cx);
                if count > 0 {
                    self.highlighted = if self.highlighted >= count {
                        0
                    } else if *delta < 0 {
                        (self.highlighted + count - 1) % count
                    } else {
                        (self.highlighted + 1) % count
                    };
                }
                self.picker_scroll.scroll_to_item(self.highlighted);
                cx.notify();
            }
            EditorEvent::Interrupt => {
                self.dismissed = true;
                self.editor
                    .update(cx, |editor, _| editor.set_suggesting(false));
                cx.notify();
            }
            _ => {}
        }
    }

    fn form_events(
        git: &GitForm,
        directory: &Entity<Editor>,
        cx: &mut Context<Self>,
    ) -> Vec<Subscription> {
        let mut events = Vec::new();
        events.push(
            cx.subscribe(
                directory,
                |this: &mut Self, _, event: &EditorEvent, cx| match event {
                    EditorEvent::Send | EditorEvent::Queue => this.add_directory(cx),
                    EditorEvent::Interrupt => this.close_directory(cx),
                    _ => {}
                },
            ),
        );
        events.push(cx.observe(&git.repository, |this: &mut Self, _, cx| {
            this.repository_changed(cx);
        }));
        for (index, field) in git.editors().into_iter().enumerate() {
            events.push(
                cx.subscribe(field, move |this: &mut Self, _, event: &EditorEvent, cx| {
                    this.git_event(index, event, cx);
                }),
            );
        }
        events
    }

    pub fn select_machine(&mut self, machine: &str, cx: &mut Context<Self>) {
        if self.pending {
            return;
        }
        if machine.is_empty() {
            return;
        }
        let has_references =
            self.directory.open || self.git.open || !self.editor.read(cx).mentions().is_empty();
        if let Some(index) = self.places.iter().position(|p| p.machine == machine) {
            if index == self.selected {
                self.unavailable = None;
            } else if !has_references {
                self.directory.path.update(cx, |e, cx| e.set_text("", cx));
                self.directory.prefill_origin = None;
                self.selected = index;
                self.unavailable = None;
                self.catalog.clear();
                self.repositories.clear();
                self.load(cx);
            } else {
                self.error = Some("Context is pinned to its executing server. Remove the marked mentions before changing server; your prompt is retained.".into());
            }
        } else {
            self.unavailable = Some(machine.to_owned());
            self.error = Some(format!(
                "{machine} is not reachable; this draft will not be rerouted."
            ));
        }
        cx.notify();
    }

    pub fn seed_project(&mut self, machine: &str, project: WorkProject, cx: &mut Context<Self>) {
        if self.has_draft(cx) {
            return;
        }
        if let Some(index) = self.places.iter().position(|p| p.machine == machine) {
            if self.selected != index {
                self.directory.path.update(cx, |e, cx| e.set_text("", cx));
                self.directory.prefill_origin = None;
                self.selected = index;
                self.catalog.clear();
                self.repositories.clear();
                self.load(cx);
            }
            self.editor
                .update(cx, |editor, cx| editor.set_text("@", cx));
            self.insert(Reference::Project(project), cx);
        }
    }

    pub(crate) fn dismiss_layer(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        if self
            .session
            .update(cx, crate::session::SessionView::dismiss_picker)
        {
            return true;
        }
        if self.git.open {
            if self.git.suggestions
                && self.repository_focused(window, cx)
                && !self.repository_results(cx).is_empty()
            {
                self.git.suggestions = false;
                self.git
                    .repository
                    .update(cx, |e, _| e.set_suggesting(false));
                cx.notify();
            } else {
                self.close_git(cx);
            }
            return true;
        }
        if self.directory.open {
            self.close_directory(cx);
            return true;
        }
        if self.picking(cx) {
            self.dismissed = true;
            self.editor.update(cx, |e, _| e.set_suggesting(false));
            cx.notify();
            return true;
        }
        false
    }

    pub fn editing_draft(&self, cx: &App) -> bool {
        self.session.read(cx).editing_draft()
    }

    pub fn close_draft(&mut self, cx: &mut Context<Self>) -> bool {
        self.session
            .update(cx, crate::session::SessionView::close_draft)
    }

    pub fn has_draft(&self, cx: &App) -> bool {
        self.directory.open || self.git.open || self.session.read(cx).initial_has_work(cx)
    }
    pub fn focus_prompt(&mut self, cx: &mut Context<Self>) {
        self.load(cx);
        self.focus = Focus::Prompt;
        cx.notify();
    }

    pub fn refresh_places(&mut self, places: Vec<Place>, cx: &mut Context<Self>) {
        // retain a disconnected selected endpoint: never silently reroute a draft.
        if let Some(selected) = self.places.get(self.selected).cloned() {
            let mut places = places;
            self.selected = places
                .iter()
                .position(|p| {
                    p.machine == selected.machine
                        && p.client.endpoint() == selected.client.endpoint()
                })
                .unwrap_or_else(|| {
                    places.push(selected);
                    places.len() - 1
                });
            self.places = places;
        } else {
            self.places = places;
            self.selected = self.places.iter().position(|p| p.local).unwrap_or(0);
            self.load(cx);
        }
        cx.notify();
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.generation;
        let Some(place) = self.places.get(self.selected).cloned() else {
            return;
        };
        self.session.update(cx, |session, cx| {
            session.retarget_empty(&place.machine, &place.client, cx);
        });
        self.loading = true;
        crate::feed::off_main(
            cx,
            move || {
                let projects = place.client.work_projects().map_err(|e| e.to_string())?;
                let sessions = place.client.list().map_err(|e| e.to_string())?;
                let catalog: Vec<_> = projects
                    .into_iter()
                    .filter(|p| !p.archived)
                    .map(Reference::Project)
                    .collect();
                Ok::<_, String>((catalog, repositories::recent(sessions)))
            },
            move |this, result, cx| {
                if generation != this.generation {
                    return;
                }
                this.loading = false;
                match result {
                    Ok((catalog, repositories)) => {
                        this.set_catalog(catalog, repositories, cx);
                        this.error = None;
                    }
                    Err(error) => this.error = Some(error),
                }
                cx.notify();
            },
        )
        .detach();
    }

    fn choice_keys(&self, cx: &App) -> Vec<String> {
        self.results(cx)
            .iter()
            .map(|reference| match reference {
                Reference::Project(p) => format!("project:{}", p.id),
                Reference::Git { repository, .. } => format!("git:{repository}"),
                _ => reference.token(),
            })
            .chain(self.actions(cx).iter().map(|action| action.label().into()))
            .collect()
    }

    fn set_catalog(
        &mut self,
        catalog: Vec<Reference>,
        repositories: Vec<repositories::Repository>,
        cx: &mut Context<Self>,
    ) {
        let previous = self.choice_keys(cx).get(self.highlighted).cloned();
        let repository = self
            .repository_results(cx)
            .get(self.git.highlighted)
            .map(|r| r.endpoint.clone());
        let was_picking = self.picking(cx);
        self.catalog = catalog;
        self.repositories = repositories;
        if self.git.open && self.git.suggestions {
            self.git.highlighted = self
                .repository_results(cx)
                .iter()
                .position(|r| Some(&r.endpoint) == repository.as_ref())
                .unwrap_or(usize::MAX);
            self.repository_changed(cx);
        }
        if was_picking {
            self.highlighted = self
                .choice_keys(cx)
                .iter()
                .position(|key| Some(key) == previous.as_ref())
                .unwrap_or(usize::MAX);
        }
    }

    fn select_reference(&mut self, reference: Reference, cx: &mut Context<Self>) {
        if self.reference_reason(&reference, cx).is_some() {
            return;
        }
        self.editing = None;
        if let Reference::Git {
            repository, branch, ..
        } = reference
        {
            self.open_git(cx);
            self.fill_repository(&repository, &branch, cx);
        } else {
            self.insert(reference, cx);
        }
    }

    fn repository_results(&self, cx: &App) -> Vec<repositories::Repository> {
        let query = self.git.repository.read(cx).text().trim().to_lowercase();
        let mut matches: Vec<_> = self
            .repositories
            .iter()
            .filter_map(|r| r.rank(&query).map(|score| (score, r)))
            .collect();
        matches.sort_by_key(|(score, _)| *score);
        matches
            .into_iter()
            .take(5)
            .map(|(_, r)| r.clone())
            .collect()
    }

    fn repository_focused(&self, window: &Window, cx: &App) -> bool {
        use ev_gui::Focusable as _;
        self.git
            .repository
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
    }

    fn repository_changed(&mut self, cx: &mut Context<Self>) {
        let query = self.git.repository.read(cx).text().to_owned();
        if query != self.git.query {
            self.git.query = query;
            self.git.highlighted = 0;
            self.git.suggestions = true;
            self.lookup_branch(cx);
        }
        let suggesting =
            self.git.open && self.git.suggestions && !self.repository_results(cx).is_empty();
        self.git
            .repository
            .update(cx, |e, _| e.set_suggesting(suggesting));
        cx.notify();
    }

    /// Prefills the branch with the remote's default once typing rests. The
    /// answer applies only while the endpoint is unchanged and the branch is
    /// still empty, so it never overwrites what the reader typed.
    fn lookup_branch(&mut self, cx: &mut Context<Self>) {
        self.git.branch_lookup = None;
        let endpoint = self.git.query.trim().to_owned();
        if !self.git.open || endpoint.is_empty() || !self.branch_empty(cx) {
            return;
        }
        self.git.branch_lookup = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(BRANCH_LOOKUP_DELAY).await;
            let asked = endpoint.clone();
            let branch = cx
                .background_executor()
                .spawn(async move { remote::default_branch(&asked) })
                .await;
            let Some(branch) = branch else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                let unchanged = this.git.repository.read(cx).text().trim() == endpoint;
                if this.git.open && unchanged && this.branch_empty(cx) {
                    this.git.branch.update(cx, |e, cx| e.set_text(&branch, cx));
                    cx.notify();
                }
            });
        }));
    }

    fn branch_empty(&self, cx: &App) -> bool {
        self.git.branch.read(cx).text().trim().is_empty()
    }

    fn fill_repository(&mut self, endpoint: &str, branch: &str, cx: &mut Context<Self>) {
        self.git
            .repository
            .update(cx, |e, cx| e.set_text(endpoint, cx));
        self.git.branch.update(cx, |e, cx| e.set_text(branch, cx));
        self.git.commit.update(cx, |e, cx| e.set_text("", cx));
        self.git.query = endpoint.into();
        self.git.suggestions = false;
        self.git.error = None;
        self.focus = Focus::GitField(1);
        cx.notify();
    }

    fn accept_repository(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.git.suggestions {
            return false;
        }
        let Some(repository) = self
            .repository_results(cx)
            .get(self.git.highlighted)
            .cloned()
        else {
            return false;
        };
        self.fill_repository(&repository.endpoint, &repository.branch, cx);
        true
    }

    fn git_event(&mut self, field: usize, event: &EditorEvent, cx: &mut Context<Self>) {
        match event {
            EditorEvent::Send | EditorEvent::Queue | EditorEvent::Complete
                if field == 0
                    && self.git.suggestions
                    && !self.repository_results(cx).is_empty() =>
            {
                self.accept_repository(cx);
            }
            EditorEvent::Send | EditorEvent::Queue => self.add_git(cx),
            EditorEvent::Move(delta) if field == 0 => {
                let count = self.repository_results(cx).len();
                if count > 0 {
                    self.git.highlighted = if self.git.highlighted >= count {
                        0
                    } else if *delta < 0 {
                        (self.git.highlighted + count - 1) % count
                    } else {
                        (self.git.highlighted + 1) % count
                    };
                }
                self.repository_scroll.scroll_to_item(self.git.highlighted);
                cx.notify();
            }
            EditorEvent::Interrupt
                if field == 0
                    && self.git.suggestions
                    && !self.repository_results(cx).is_empty() =>
            {
                self.git.suggestions = false;
                self.git
                    .repository
                    .update(cx, |e, _| e.set_suggesting(false));
                cx.notify();
            }
            EditorEvent::Interrupt => self.close_git(cx),
            _ => {}
        }
    }

    fn repository_picker(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> ev_gui::Stateful<ev_gui::Div> {
        let mut picker = div()
            .id("repository-picker-rows")
            .max_h(px(
                (f32::from(window.viewport_size().height) * 0.4).min(260.)
            ))
            .overflow_y_scroll()
            .track_scroll(&self.repository_scroll)
            .flex()
            .flex_col()
            .gap_1();
        for (index, repository) in self.repository_results(cx).into_iter().enumerate() {
            picker = picker.child(
                menu_row(
                    ("repository-suggestion", index),
                    Icon::GitFork,
                    format!("{} · {}", repository.name, repository.branch),
                    repository.endpoint.clone(),
                    self.git.highlighted == index,
                    false,
                )
                .on_mouse_down(
                    ev_gui::MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        this.fill_repository(&repository.endpoint, &repository.branch, cx);
                    }),
                ),
            );
        }
        picker
    }

    fn picking(&self, cx: &App) -> bool {
        !self.dismissed && self.editor.read(cx).mention_query().is_some()
    }
    fn results(&self, cx: &App) -> Vec<Reference> {
        let query = self
            .editor
            .read(cx)
            .mention_query()
            .map(|(_, query)| query.to_lowercase())
            .unwrap_or_default();
        let q = query.strip_prefix("repo:").unwrap_or(&query);
        let mut results: Vec<_> = self
            .catalog
            .iter()
            .filter(|r| r.token().to_lowercase().contains(&query))
            .cloned()
            .collect();
        results.extend(
            self.repositories
                .iter()
                .filter(|r| r.matches(q))
                .map(|r| Reference::Git {
                    repository: r.endpoint.clone(),
                    branch: r.branch.clone(),
                    commit: String::new(),
                }),
        );
        results.sort_by_key(|r| {
            let label = match r {
                Reference::Git { repository, .. } => repositories::name(repository),
                _ => r.label().to_owned(),
            }
            .to_lowercase();
            if label == q || label.rsplit('/').next() == Some(q) {
                0
            } else if label.starts_with(q) {
                1
            } else {
                2
            }
        });
        results.truncate(12);
        if let Some((_, query)) = self.editor.read(cx).mention_query()
            && let Some(path) = query.strip_prefix("dir:")
            && crate::directory_session::check_path(path).is_ok()
        {
            results.insert(0, Reference::Directory(path.into()));
        }
        results
    }

    fn action_offered(&self, action: ContextAction, cx: &App) -> bool {
        let query = self
            .editor
            .read(cx)
            .mention_query()
            .map(|(_, q)| q.to_lowercase())
            .unwrap_or_default();
        let q = query.trim_end_matches(':');
        let aliases = match action {
            ContextAction::Folder => "folder copy",
            ContextAction::Directory => "dir directory existing",
            ContextAction::Git => "git repo repository clone",
        };
        let matches = q.is_empty()
            || aliases.split_whitespace().any(|word| word.starts_with(q))
            || matches!(action, ContextAction::Directory) && q.starts_with("dir:")
            || matches!(action, ContextAction::Git)
                && (q.starts_with("https://") || q.starts_with("ssh://") || q.starts_with("git@"));
        matches
            && (!matches!(action, ContextAction::Folder)
                || self
                    .places
                    .get(self.selected)
                    .is_some_and(|p| matches!(p.client.endpoint(), ev_client::Endpoint::Socket(_))))
    }

    fn actions(&self, cx: &App) -> Vec<ContextAction> {
        [
            ContextAction::Folder,
            ContextAction::Directory,
            ContextAction::Git,
        ]
        .into_iter()
        .filter(|action| self.action_offered(*action, cx))
        .collect()
    }

    fn choice_count(&self, cx: &App) -> usize {
        self.results(cx).len() + self.actions(cx).len()
    }

    fn choose(&mut self, cx: &mut Context<Self>) {
        let results = self.results(cx);
        if let Some(reference) = results.get(self.highlighted).cloned() {
            self.select_reference(reference, cx);
        } else if let Some(action) = self
            .actions(cx)
            .get(self.highlighted.saturating_sub(results.len()))
        {
            self.context_action(*action, cx);
        }
    }

    fn reference_reason(&self, reference: &Reference, cx: &App) -> Option<&'static str> {
        let live: Vec<_> = self
            .editor
            .read(cx)
            .mentions()
            .iter()
            .filter(|m| Some(&m.key) != self.editing.as_ref())
            .filter_map(|m| self.references.get(&m.key))
            .collect();
        let directory = live.iter().any(|r| matches!(r, Reference::Directory(_)));
        match reference {
            Reference::Project(_) if live.iter().any(|r| matches!(r, Reference::Project(_))) => {
                Some("A project is already selected")
            }
            Reference::Directory(_) if directory => Some("A directory is already selected"),
            Reference::Directory(_)
                if live
                    .iter()
                    .any(|r| matches!(r, Reference::Git { .. } | Reference::Folder(_))) =>
            {
                Some("Remove copied inputs to work in place")
            }
            Reference::Git { .. } | Reference::Folder(_) if directory => {
                Some("Remove the existing directory to add a copy")
            }
            _ => None,
        }
    }

    fn action_reason(&self, action: ContextAction, cx: &App) -> Option<&'static str> {
        let reference = match action {
            ContextAction::Directory => Reference::Directory(String::new()),
            _ => Reference::Folder(String::new()),
        };
        self.reference_reason(&reference, cx)
    }

    fn add_context_at(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending || self.git.open || self.directory.open {
            return;
        }
        if self.editor.read(cx).mention_query().is_none() {
            let end = self.editor.read(cx).text().len();
            // use the editor's input path so accepted mention identities survive.
            self.editor.update(cx, |editor, cx| {
                use ev_gui::EntityInputHandler as _;
                let offset = editor.text()[..end].encode_utf16().count();
                let prefix =
                    if editor.text().is_empty() || editor.text().ends_with(char::is_whitespace) {
                        "@"
                    } else {
                        " @"
                    };
                editor.replace_text_in_range(Some(offset..offset), prefix, window, cx);
            });
        }
        self.dismissed = false;
        self.highlighted = 0;
        self.focus = Focus::Prompt;
        cx.notify();
    }

    fn edit_reference(&mut self, key: &str, cx: &mut Context<Self>) {
        if self.pending {
            return;
        }
        let Some(reference) = self.references.get(key).cloned() else {
            return;
        };
        match reference {
            Reference::Git {
                repository,
                branch,
                commit,
            } => {
                self.open_git(cx);
                self.fill_repository(&repository, &branch, cx);
                self.git.pin_open = !commit.is_empty();
                self.git.commit.update(cx, |e, cx| e.set_text(&commit, cx));
            }
            Reference::Directory(path) => {
                self.open_directory(cx);
                self.directory
                    .path
                    .update(cx, |e, cx| e.set_text(&path, cx));
            }
            _ => return,
        }
        self.editing = Some(key.into());
    }

    fn remove_reference(&mut self, key: &str, cx: &mut Context<Self>) {
        if self.pending {
            return;
        }
        if !self.editor.update(cx, |e, cx| e.remove_mention(key, cx)) {
            return;
        }
        self.references.remove(key);
        if self.editing.as_deref() == Some(key) {
            self.close_git(cx);
            self.close_directory(cx);
        }
        self.error = None;
        self.focus = Focus::Prompt;
        cx.notify();
    }

    fn context_controls(&self, cx: &mut Context<Self>) -> ev_gui::Div {
        let mut row = div()
            .px(px(theme::READING_INSET))
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2();
        if !self.git.open && !self.directory.open {
            row = row.child(
                quiet_button("add-context")
                    .debug_selector(|| "new-session-add-context".into())
                    .child(icons::icon(Icon::Plus, 12., theme::muted()))
                    .child("Add context")
                    .on_click(cx.listener(|this, _, window, cx| this.add_context_at(window, cx))),
            );
        }
        for mention in self.editor.read(cx).mentions() {
            let Some(reference) = self.references.get(&mention.key) else {
                continue;
            };
            let key = mention.key.clone();
            let remove = key.clone();
            let editable = matches!(reference, Reference::Git { .. } | Reference::Directory(_));
            let label = reference.display_label();
            row = row.child(
                div()
                    .flex()
                    .items_center()
                    .min_w_0()
                    .max_w_full()
                    .rounded_md()
                    .border_1()
                    .border_color(theme::border())
                    .bg(theme::panel())
                    .child(if editable {
                        quiet_button(ev_gui::ElementId::Name(
                            format!("edit-context/{key}").into(),
                        ))
                        .child(div().min_w_0().truncate().child(label))
                        .child(icons::icon(Icon::Pencil, 11., theme::muted()))
                        .on_click(cx.listener(move |this, _, _, cx| this.edit_reference(&key, cx)))
                        .into_any_element()
                    } else {
                        div()
                            .px_2()
                            .py_1p5()
                            .text_xs()
                            .text_color(theme::muted())
                            .truncate()
                            .child(label)
                            .into_any_element()
                    })
                    .child(
                        quiet_button(ev_gui::ElementId::Name(
                            format!("remove-context/{remove}").into(),
                        ))
                        .child(icons::icon(Icon::X, 12., theme::muted()))
                        .tooltip(|_, cx| cx.new(|_| crate::cards::Tip("Remove context")).into())
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.remove_reference(&remove, cx)),
                        ),
                    ),
            );
        }
        row
    }

    fn context_action(&mut self, action: ContextAction, cx: &mut Context<Self>) {
        if self.action_reason(action, cx).is_some() {
            return;
        }
        self.editing = None;
        match action {
            ContextAction::Folder => {
                self.focus = Focus::Folder;
                cx.notify();
            }
            ContextAction::Directory => self.open_directory(cx),
            ContextAction::Git => self.open_git(cx),
        }
    }

    fn insert(&mut self, reference: Reference, cx: &mut Context<Self>) -> bool {
        if self.pending {
            return false;
        }
        if matches!(reference, Reference::Project(_))
            && self
                .editor
                .read(cx)
                .mentions()
                .iter()
                .filter(|m| Some(&m.key) != self.editing.as_ref())
                .any(|m| matches!(self.references.get(&m.key), Some(Reference::Project(_))))
        {
            self.error = Some("Only one project can organize a session. Remove the existing project mention first.".into());
            cx.notify();
            return false;
        }
        let mut live: Vec<_> = self
            .editor
            .read(cx)
            .mentions()
            .iter()
            .filter(|m| Some(&m.key) != self.editing.as_ref())
            .filter_map(|m| self.references.get(&m.key))
            .collect();
        live.push(&reference);
        if let Err(error) = freeze(&live) {
            self.error = Some(error);
            cx.notify();
            return false;
        }
        let range = if let Some(key) = &self.editing {
            self.editor
                .read(cx)
                .mentions()
                .iter()
                .find(|m| &m.key == key)
                .map(|m| {
                    let mut range = m.range.clone();
                    if self.editor.read(cx).text()[range.end..].starts_with(' ') {
                        range.end += 1;
                    }
                    range
                })
        } else {
            self.editor.read(cx).mention_query().map(|(range, _)| range)
        };
        let Some(range) = range else {
            self.error = Some(
                "This context changed. Close setup and choose it again with Add context.".into(),
            );
            cx.notify();
            return false;
        };
        self.next_key += 1;
        let key = self.next_key.to_string();
        let token = reference.token();
        let directory = matches!(reference, Reference::Directory(_));
        self.references.insert(key.clone(), reference);
        self.editor.update(cx, |editor, cx| {
            editor.insert_mention(range, &token, key, cx);
        });
        if directory {
            self.git.open = false;
            self.close_directory(cx);
        }
        self.editing = None;
        self.focus = Focus::Prompt;
        self.error = None;
        self.dismissed = true;
        cx.notify();
        true
    }

    fn folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self
            .places
            .get(self.selected)
            .is_some_and(|p| matches!(p.client.endpoint(), ev_client::Endpoint::Socket(_)))
        {
            return;
        }
        let receiver = cx.prompt_for_paths(ev_gui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Copy folder into new session".into()),
        });
        let _ = window;
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = receiver.await
                && let Some(path) = paths.first()
            {
                let reference = Reference::Folder(path.to_string_lossy().into_owned());
                let _ = this.update(cx, |this, cx| {
                    if generation == this.generation {
                        this.insert(reference, cx);
                    }
                });
            }
        })
        .detach();
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        if self.pending {
            return;
        }
        if self.directory.open || self.git.open || self.unavailable.is_some() {
            return;
        }
        let text = self.editor.read(cx).text().trim().to_owned();
        if self.editor.read(cx).provisional_range().is_some() {
            return;
        }
        let images = match self.session.read(cx).initial_images() {
            Ok(images) => images,
            Err(why) => {
                self.error = Some(why);
                cx.notify();
                return;
            }
        };
        if text.is_empty() && images.is_empty() {
            return;
        }
        let Some(place) = self.places.get(self.selected) else {
            self.error = Some("No executing server is reachable. Start ev serve locally.".into());
            cx.notify();
            return;
        };
        let live: Vec<_> = self
            .editor
            .read(cx)
            .mentions()
            .iter()
            .filter_map(|m| self.references.get(&m.key))
            .collect();
        let (project_id, cwd, inputs) = match freeze(&live) {
            Ok(intent) => intent,
            Err(error) => {
                self.error = Some(error);
                cx.notify();
                return;
            }
        };
        let settings = self.session.read(cx).initial_settings();
        let submit = Submit {
            composer: self.session.clone(),
            images,
            machine: place.machine.clone(),
            client: place.client.clone(),
            create: Create {
                id: ev_client::new_input_id(),
                general: cwd.is_none(),
                cwd: cwd.unwrap_or_default(),
                project_id,
                provider: settings.provider,
                model: settings.model,
                effort: settings.effort,
                ..Create::default()
            },
            inputs,
            first: Input {
                id: ev_client::new_input_id(),
                text,
                mode: ev_protocol::QUEUE.into(),
                ..Input::default()
            },
        };
        self.pending = true;
        self.editor
            .update(cx, |editor, cx| editor.set_enabled(false, cx));
        cx.emit(submit);
    }

    pub fn rejected(&mut self, cx: &mut Context<Self>) {
        self.pending = false;
        self.editor
            .update(cx, |editor, cx| editor.set_enabled(true, cx));
    }

    pub fn accepted(&mut self, cx: &mut Context<Self>) {
        self.rejected(cx);
        self.editor.update(cx, |editor, cx| editor.set_text("", cx));
        self.references.clear();
        cx.notify();
    }
}

type Intent = (Option<String>, Option<String>, Vec<VolumeInput>);
fn freeze(references: &[&Reference]) -> Result<Intent, String> {
    let mut cwd = None;
    for reference in references {
        if let Reference::Directory(path) = reference {
            crate::directory_session::check_path(path)?;
            if cwd.replace(path.clone()).is_some() {
                return Err(
                    "Only one directory can be used. Remove the existing directory mention first."
                        .into(),
                );
            }
        }
    }
    if cwd.is_some()
        && references
            .iter()
            .any(|r| !matches!(r, Reference::Directory(_) | Reference::Project(_)))
    {
        return Err(
            "Directory sessions work in place and cannot use copied inputs or managed outputs."
                .into(),
        );
    }
    let mut project = None;
    let mut inputs: Vec<VolumeInput> = Vec::new();
    let mut seen = HashSet::new();
    for reference in references {
        let mut input = VolumeInput::default();
        let identity = match reference {
            Reference::Project(p) => {
                project = Some(p.id.clone());
                continue;
            }
            Reference::Directory(_) => continue,
            Reference::Git {
                repository,
                branch,
                commit,
            } => {
                input.repository.clone_from(repository);
                input.branch.clone_from(branch);
                input.commit.clone_from(commit);
                ("git", repository.as_str(), branch.as_str(), commit.as_str())
            }
            Reference::Folder(path) => {
                input.directory.clone_from(path);
                ("folder", path.as_str(), "", "")
            }
        };
        if !seen.insert(identity) {
            continue;
        }
        let base: String = reference
            .label()
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '-'
                }
            })
            .take(48)
            .collect();
        let base = if base.starts_with(|c: char| c.is_ascii_alphanumeric()) {
            base
        } else {
            format!("input-{base}")
        };
        let mut name = base.clone();
        let mut suffix = 2;
        while inputs.iter().any(|input| input.name == name) {
            name = format!("{base}-{suffix}");
            suffix += 1;
        }
        input.name = name;
        inputs.push(input);
    }
    Ok((project, cwd, inputs))
}

impl NewSession {
    fn open_directory(&mut self, cx: &mut Context<Self>) {
        if self.pending {
            return;
        }
        if let Some((_, query)) = self.editor.read(cx).mention_query()
            && let Some(path) = query.strip_prefix("dir:")
            && !path.is_empty()
            && self.directory.prefill_origin.as_deref() != Some(path)
        {
            let path = path.to_owned();
            self.directory
                .path
                .update(cx, |e, cx| e.set_text(&path, cx));
            self.directory.prefill_origin = Some(path);
        }
        self.git.open = false;
        self.directory.open = true;
        self.directory.error = None;
        self.git.error = None;
        self.dismissed = true;
        self.focus = Focus::Directory;
        cx.notify();
    }

    fn close_directory(&mut self, cx: &mut Context<Self>) {
        self.directory.open = false;
        self.directory.error = None;
        self.editing = None;
        self.focus = Focus::Prompt;
        cx.notify();
    }

    fn add_directory(&mut self, cx: &mut Context<Self>) {
        let path = self.directory.path.read(cx).text().to_owned();
        if let Err(error) = crate::directory_session::check_path(&path) {
            self.directory.error = Some(error);
            self.focus = Focus::Directory;
            cx.notify();
            return;
        }
        self.directory.error = None;
        if self.insert(Reference::Directory(path), cx) {
            self.close_directory(cx);
        }
    }

    fn directory_form(&self, cx: &mut Context<Self>) -> ev_gui::Div {
        setup_card(
            "Existing directory",
            "Changes are made directly in this directory.",
        )
        .track_focus(&self.form_focus[1])
        .capture_key_down(ev_view_ui::controls::plain_tab_navigation)
        .capture_action(cx.listener(|_, _: &crate::editor::Complete, window, cx| {
            window.focus_next();
            cx.stop_propagation();
        }))
        .child(crate::forms::field(
            "Directory",
            crate::forms::input(&self.directory.path, 34.),
        ))
        .children(self.directory.error.as_ref().map(|error| validation(error)))
        .child(
            div()
                .flex()
                .gap_2()
                .mt_1()
                .child(
                    button("add-directory", "Use directory")
                        .on_click(cx.listener(|this, _, _, cx| this.add_directory(cx))),
                )
                .child(
                    quiet_button("cancel-directory")
                        .child("Cancel")
                        .on_click(cx.listener(|this, _, _, cx| this.close_directory(cx))),
                ),
        )
    }

    fn open_git(&mut self, cx: &mut Context<Self>) {
        if self.pending {
            return;
        }
        self.directory.open = false;
        self.git.open = true;
        self.git.suggestions = true;
        self.git.highlighted = 0;
        self.git.error = None;
        self.directory.error = None;
        self.dismissed = true;
        self.focus = Focus::Git;
        self.repository_changed(cx);
        cx.notify();
    }

    fn add_git(&mut self, cx: &mut Context<Self>) {
        if self.pending {
            return;
        }
        let repository = self.git.repository.read(cx).text().trim().to_owned();
        let branch = self.git.branch.read(cx).text().trim().to_owned();
        let commit = self.git.commit.read(cx).text().trim().to_owned();
        let invalid = if repository.is_empty() {
            Some((0, "Enter a repository URL or SSH endpoint."))
        } else if branch.is_empty() {
            Some((1, "Enter the branch to copy."))
        } else if !commit.is_empty() && !ev_protocol::is_lower_hex(&commit, 40) {
            Some((2, "Use a full 40-character lowercase commit hash."))
        } else {
            None
        };
        self.git.error = invalid.map(|(field, text)| (field, text.into()));
        if let Some((field, _)) = &self.git.error {
            if *field == 2 {
                self.git.pin_open = true;
            }
            self.focus = Focus::GitField(*field);
            cx.notify();
            return;
        }
        if self.editing.is_none() && self.editor.read(cx).mention_query().is_none() {
            self.error = Some("Type @ in the prompt to choose where to add this copy.".into());
            cx.notify();
            return;
        }
        // the prompt keeps its mention range while the explicit fields have focus.
        if !self.insert(
            Reference::Git {
                repository,
                branch,
                commit,
            },
            cx,
        ) {
            return;
        }
        self.git.open = false;
        for editor in self.git.editors() {
            editor.update(cx, |editor, cx| editor.set_text("", cx));
        }
        self.focus = Focus::Prompt;
        cx.notify();
    }

    fn close_git(&mut self, cx: &mut Context<Self>) {
        self.git.open = false;
        self.git.error = None;
        self.editing = None;
        self.focus = Focus::Prompt;
        cx.notify();
    }

    fn git_error(&self, field: usize) -> Option<ev_gui::Div> {
        self.git
            .error
            .as_ref()
            .filter(|(index, _)| *index == field)
            .map(|(_, error)| {
                div()
                    .text_sm()
                    .text_color(theme::danger())
                    .child(error.clone())
            })
    }

    fn git_form(&self, window: &Window, cx: &mut Context<Self>) -> ev_gui::Stateful<ev_gui::Div> {
        use crate::forms::{field, input};
        let view = cx.weak_entity();
        setup_card(
            "Repository",
            "A fresh working copy, prepared when you send.",
        )
        .on_children_prepainted(move |_, window, cx| {
            let _ = view.update(cx, |this, cx| {
                if let Some(target) = this.reveal_form.take()
                    && target.is_focused(window)
                    && this.reveal_page_to_form()
                {
                    cx.notify();
                }
            });
        })
        .id("new-session-git-card")
        .track_focus(&self.form_focus[0])
        .max_h(px(
            (f32::from(window.viewport_size().height) - 240.).max(180.)
        ))
        .overflow_y_scroll()
        .track_scroll(&self.git.scroll)
        .capture_key_down(
            cx.listener(|this, event: &ev_gui::KeyDownEvent, window, cx| {
                this.git_key(event, window, cx);
            }),
        )
        .capture_action(
            cx.listener(|this, _: &crate::editor::Complete, window, cx| {
                if !this.repository_focused(window, cx) || !this.accept_repository(cx) {
                    window.focus_next();
                }
                this.reveal_git_focus(window, cx);
                cx.stop_propagation();
            }),
        )
        .debug_selector(|| "new-session-git-form".into())
        .child(self.repository_field(window, cx).flex_none())
        .child(
            div()
                .flex_none()
                .child(field(
                    "Branch",
                    input(&self.git.branch, 34.).debug_selector(|| "new-session-branch".into()),
                ))
                .children(self.git_error(1)),
        )
        // the optional pin follows the actions, so Tab reaches Add first.
        .child(
            div()
                .flex_none()
                .flex()
                .gap_2()
                .mt_1()
                .child(
                    button(
                        "add-git-copy",
                        if self.editing.is_some() {
                            "Update repository"
                        } else {
                            "Add repository"
                        },
                    )
                    .track_focus(&self.git.controls[1])
                    .debug_selector(|| "new-session-add-repository".into())
                    .on_click(cx.listener(|this, _, _, cx| this.add_git(cx))),
                )
                .child(
                    quiet_button("cancel-git-copy")
                        .track_focus(&self.git.controls[2])
                        .child("Cancel")
                        .on_click(cx.listener(|this, _, _, cx| this.close_git(cx))),
                ),
        )
        .child(
            self.git_pin(cx)
                .when(!self.git.pin_open, ev_gui::Styled::mb_2),
        )
        .when(self.git.pin_open, |d| {
            d.child(
                div()
                    .flex_none()
                    .pb_2()
                    .child(field("Commit", input(&self.git.commit, 34.)))
                    .children(self.git_error(2)),
            )
        })
    }

    fn git_pin(&self, cx: &mut Context<Self>) -> ev_gui::Stateful<ev_gui::Div> {
        quiet_button("pin-git-commit")
            .flex_none()
            .track_focus(&self.git.controls[0])
            .debug_selector(|| "new-session-pin".into())
            .child(icons::icon(
                Icon::chevron(self.git.pin_open),
                12.,
                theme::muted(),
            ))
            .child(if self.git.commit.read(cx).text().is_empty() {
                "Pin to commit".to_owned()
            } else {
                format!("Pinned to {}", self.git.commit.read(cx).text())
            })
            .on_click(cx.listener(|this, _, _, cx| {
                this.git.pin_open = !this.git.pin_open;
                cx.notify();
            }))
    }

    fn context_picker(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> ev_gui::Stateful<ev_gui::Div> {
        let mut picker = div()
            .id("context-picker-rows")
            .debug_selector(|| "new-session-context-results".into())
            .max_h(px(
                (f32::from(window.viewport_size().height) * 0.45).min(320.)
            ))
            .overflow_y_scroll()
            .track_scroll(&self.picker_scroll)
            .flex()
            .flex_col()
            .gap_1();
        let results = self.results(cx);
        let count = results.len();
        for (index, reference) in results.into_iter().enumerate() {
            let reason = self.reference_reason(&reference, cx);
            let icon = match &reference {
                Reference::Git { .. } => Icon::GitFork,
                _ => Icon::Folder,
            };
            let detail = reason.unwrap_or(reference.detail()).to_owned();
            picker = picker.child(
                menu_row(
                    ("mention", index),
                    icon,
                    reference.display_label(),
                    detail,
                    self.highlighted == index,
                    reason.is_some(),
                )
                .when(reason.is_none(), |d| {
                    d.on_mouse_down(
                        ev_gui::MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.select_reference(reference.clone(), cx);
                        }),
                    )
                }),
            );
        }
        for (offset, action) in self.actions(cx).into_iter().enumerate() {
            let reason = self.action_reason(action, cx);
            picker = picker.child(
                menu_row(
                    ("context-action", offset),
                    action.icon(),
                    action.label().into(),
                    reason.unwrap_or(action.detail()).into(),
                    self.highlighted == count + offset,
                    reason.is_some(),
                )
                .when(count > 0 && offset == 0, |d| {
                    d.mt_1().border_t_1().border_color(theme::border())
                })
                .when(reason.is_none(), |d| {
                    d.on_mouse_down(
                        ev_gui::MouseButton::Left,
                        cx.listener(move |this, _, _, cx| this.context_action(action, cx)),
                    )
                }),
            );
        }
        if self.loading {
            picker = picker.child(
                div()
                    .p_3()
                    .text_xs()
                    .text_color(theme::muted())
                    .child("Loading context..."),
            );
        } else if self.choice_count(cx) == 0 {
            picker = picker.child(
                div()
                    .p_3()
                    .text_sm()
                    .text_color(theme::muted())
                    .child("No matches. Try a project, repository, or directory."),
            );
        }
        picker
    }

    fn machine_controls(&self, cx: &mut Context<Self>) -> ev_gui::Div {
        let mut machines = div().flex().flex_wrap().gap_2();
        for (index, place) in self.places.iter().enumerate() {
            machines = machines.child(
                button(("draft-machine", index), place.machine.clone())
                    .when(index == self.selected, |d| d.bg(theme::selected()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(place) = this.places.get(index) {
                            let machine = place.machine.clone();
                            this.select_machine(&machine, cx);
                        }
                    })),
            );
        }
        machines
    }

    fn page_key(
        &mut self,
        event: &ev_gui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use ev_gui::Focusable as _;
        if self
            .session
            .update(cx, |view, cx| view.picker_key(event, window, cx))
        {
            self.picker_key_up = matches!(event.keystroke.key.as_str(), "enter" | "space")
                .then(|| event.keystroke.key.clone());
            return;
        }
        let modifiers = event.keystroke.modifiers;
        if event.keystroke.key == "escape" && (self.git.open || self.directory.open) {
            let field = self
                .git
                .editors()
                .iter()
                .any(|e| e.read(cx).focus_handle(cx).is_focused(window))
                || self
                    .directory
                    .path
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window);
            if !field {
                self.close_git(cx);
                self.close_directory(cx);
                cx.stop_propagation();
            }
            return;
        }
        if event.keystroke.key != "tab" || modifiers.platform || modifiers.control || modifiers.alt
        {
            return;
        }
        let prompt = self.editor.read(cx).focus_handle(cx).is_focused(window);
        if prompt && modifiers.shift {
            self.dismissed = true;
            window.focus_prev();
            cx.stop_propagation();
        } else if !prompt
            && !self
                .form_focus
                .iter()
                .any(|h| h.contains_focused(window, cx))
        {
            ev_view_ui::controls::plain_tab_navigation(event, window, cx);
        }
    }

    fn apply_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let reveal = !matches!(self.focus, Focus::None);
        match self.focus {
            Focus::Prompt => self.session.read(cx).focus_box(window, cx),
            Focus::Next => window.focus_next(),
            Focus::None => {}
            Focus::Folder => self.folder(window, cx),
            Focus::Directory => {
                use ev_gui::Focusable as _;
                self.directory.path.read(cx).focus_handle(cx).focus(window);
            }
            Focus::GitField(field) => {
                use ev_gui::Focusable as _;
                self.git.editors()[field]
                    .read(cx)
                    .focus_handle(cx)
                    .focus(window);
            }
            Focus::Git => {
                use ev_gui::Focusable as _;
                self.git.repository.read(cx).focus_handle(cx).focus(window);
            }
        }
        self.focus = Focus::None;
        if reveal {
            self.reveal_git_focus(window, cx);
        }
    }

    fn reveal_git_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use ev_gui::Focusable as _;
        if !self.git.open {
            return;
        }
        let field = self
            .git
            .editors()
            .iter()
            .position(|e| e.read(cx).focus_handle(cx).is_focused(window));
        let control = self.git.controls.iter().position(|h| h.is_focused(window));
        // card children: heading, repository, branch, actions, pin, commit.
        let section = match (field, control) {
            (Some(0), _) => 1,
            (Some(1), _) => 2,
            (Some(2), _) => 5,
            (_, Some(0)) => 4,
            (_, Some(_)) => 3,
            _ => return,
        };
        self.git.scroll.scroll_to_item(section);
        self.reveal_form = window.focused(cx);
        self.reveal_page_to_form();
    }

    fn reveal_page_to_form(&self) -> bool {
        let bounds = self.git.scroll.bounds();
        let viewport = self.page_scroll.bounds();
        let delta = if bounds.bottom() > viewport.bottom() - px(12.) {
            viewport.bottom() - bounds.bottom() - px(12.)
        } else if bounds.top() < viewport.top() {
            viewport.top() - bounds.top()
        } else {
            px(0.)
        };
        if bounds.size.height == px(0.) || viewport.size.height == px(0.) {
            return false;
        }
        if delta == px(0.) {
            return false;
        }
        let mut offset = self.page_scroll.offset();
        offset.y += delta;
        self.page_scroll.set_offset(offset);
        true
    }

    fn git_key(
        &mut self,
        event: &ev_gui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let modifiers = event.keystroke.modifiers;
        if event.keystroke.key == "tab"
            && !modifiers.shift
            && !modifiers.platform
            && !modifiers.control
            && !modifiers.alt
            && self.repository_focused(window, cx)
            && self.accept_repository(cx)
        {
            cx.stop_propagation();
        } else {
            ev_view_ui::controls::plain_tab_navigation(event, window, cx);
        }
        self.reveal_git_focus(window, cx);
    }

    fn repository_field(&self, window: &Window, cx: &mut Context<Self>) -> ev_gui::Div {
        div()
            .relative()
            .child(crate::forms::field(
                "Repository",
                crate::forms::input(&self.git.repository, 34.)
                    .debug_selector(|| "new-session-repository".into()),
            ))
            .children(self.git_error(0))
            .when(
                self.git.suggestions
                    && self.repository_focused(window, cx)
                    && !self.repository_results(cx).is_empty(),
                |d| {
                    d.child(div().absolute().left_0().top(ev_gui::relative(1.)).child(
                        ev_gui::deferred(
                            ev_gui::anchored().snap_to_window().child(
                                menu_panel(window).child(self.repository_picker(window, cx)),
                            ),
                        ),
                    ))
                },
            )
    }

    fn prompt_surface(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> ev_gui::Stateful<ev_gui::Div> {
        div()
            .id("new-session-prompt")
            .relative()
            .w_full()
            .min_w_0()
            .child(self.session.clone())
            .when(
                self.picking(cx) && !self.git.open && !self.directory.open,
                |surface| {
                    surface.child(
                        div()
                            .absolute()
                            .left(px(theme::READING_INSET))
                            .top(ev_gui::relative(1.))
                            .child(ev_gui::deferred(
                                ev_gui::anchored().snap_to_window().child(
                                    menu_panel(window)
                                        .debug_selector(|| "new-session-context-menu".into())
                                        .child(self.context_picker(window, cx))
                                        .child(
                                            div()
                                                .px_2()
                                                .pt_2()
                                                .mt_1()
                                                .border_t_1()
                                                .border_color(theme::border())
                                                .text_size(px(10.))
                                                .text_color(theme::muted())
                                                .child("↑ ↓ Browse   Tab Select   Esc Close"),
                                        ),
                                ),
                            )),
                    )
                },
            )
    }
}

impl Render for NewSession {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.apply_focus(window, cx);
        let prompt = self.prompt_surface(window, cx);
        let height = f32::from(window.viewport_size().height);
        let top = if height < 650. {
            28.
        } else {
            (height * 0.20).min(180.)
        };
        div()
            .id("new-session-page")
            .tab_group()
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.page_scroll)
            .capture_key_up(cx.listener(|this, event: &ev_gui::KeyUpEvent, _, cx| {
                if this.picker_key_up.as_deref() == Some(event.keystroke.key.as_str()) {
                    this.picker_key_up = None;
                    cx.stop_propagation();
                }
            }))
            .capture_key_down(
                cx.listener(|this, event: &ev_gui::KeyDownEvent, window, cx| {
                    this.page_key(event, window, cx);
                }),
            )
            .flex()
            .flex_col()
            .items_center()
            .bg(theme::ground())
            .text_color(theme::text())
            .child(
                div()
                    .flex_none()
                    .w_full()
                    .max_w(px(theme::READING_MEASURE + 2. * theme::READING_INSET))
                    .pt(px(top))
                    .pb_8()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .debug_selector(|| "new-session-heading".into())
                            .px(px(theme::READING_INSET))
                            .mb_2()
                            .text_2xl()
                            .child("What would you like to do?"),
                    )
                    .child(prompt)
                    .child(self.context_controls(cx))
                    .when(self.directory.open, |d| {
                        d.child(
                            div()
                                .px(px(theme::READING_INSET))
                                .child(self.directory_form(cx)),
                        )
                    })
                    .when(self.git.open, |d| {
                        d.child(
                            div()
                                .px(px(theme::READING_INSET))
                                .child(self.git_form(window, cx)),
                        )
                    })
                    .children(
                        self.error.as_ref().map(|error| {
                            div().px(px(theme::READING_INSET)).child(validation(error))
                        }),
                    )
                    .when(self.places.len() > 1, |d| {
                        d.child(
                            div()
                                .px(px(theme::READING_INSET))
                                .child(self.machine_controls(cx)),
                        )
                    })
                    .when(self.places.len() == 1, |d| {
                        d.child(
                            div()
                                .px(px(theme::READING_INSET))
                                .text_xs()
                                .text_color(theme::muted())
                                .child(format!("Runs on {}", self.places[0].machine)),
                        )
                    }),
            )
    }
}

fn button(
    id: impl Into<ev_gui::ElementId>,
    label: impl Into<ev_gui::SharedString>,
) -> ev_gui::Stateful<ev_gui::Div> {
    crate::cards::button(id, false)
        .tab_index(0)
        .text_sm()
        .focus(|b| b.border_color(theme::accent()))
        .child(label.into())
}

fn quiet_button(id: impl Into<ev_gui::ElementId>) -> ev_gui::Stateful<ev_gui::Div> {
    crate::cards::clickable(id)
        .tab_index(0)
        .flex()
        .items_center()
        .gap_1p5()
        .px_2()
        .py_1p5()
        .rounded_md()
        .border_1()
        .border_color(ev_gui::transparent_black())
        .text_xs()
        .text_color(theme::muted())
        .hover(|d| d.bg(theme::hover()).text_color(theme::text()))
        .focus(|d| d.border_color(theme::accent()))
}

fn validation(error: &str) -> ev_gui::Div {
    div()
        .text_xs()
        .text_color(theme::danger())
        .child(error.to_owned())
}

fn setup_card(title: &'static str, detail: &'static str) -> ev_gui::Div {
    div()
        .p_4()
        .rounded_lg()
        .border_1()
        .border_color(theme::border())
        .bg(theme::raised())
        .flex()
        .flex_col()
        .gap_3()
        .child(
            div()
                .flex_none()
                .flex()
                .flex_col()
                .gap_1()
                .mb_1()
                .child(
                    div()
                        .text_sm()
                        .font_weight(ev_gui::FontWeight::MEDIUM)
                        .child(title),
                )
                .child(div().text_xs().text_color(theme::muted()).child(detail)),
        )
}

fn menu_panel(window: &Window) -> ev_gui::Div {
    div()
        .w(px(
            360_f32.min(f32::from(window.viewport_size().width) - 24.)
        ))
        .p(px(6.))
        .rounded_lg()
        .border_1()
        .border_color(theme::border())
        .bg(theme::raised())
        .shadow_md()
        .occlude()
}

fn menu_row(
    id: impl Into<ev_gui::ElementId>,
    icon: Icon,
    title: String,
    detail: String,
    selected: bool,
    disabled: bool,
) -> ev_gui::Stateful<ev_gui::Div> {
    crate::cards::clickable(id)
        .flex_none()
        .flex()
        .items_center()
        .gap_3()
        .px_2p5()
        .py_2()
        .rounded_md()
        .when(selected, |d| d.bg(theme::selected()))
        .when(!disabled, |d| d.hover(|d| d.bg(theme::hover())))
        .child(icons::icon(icon, 15., theme::muted()).flex_none())
        .child(
            div()
                .min_w_0()
                .flex_1()
                .flex()
                .flex_col()
                .gap_0p5()
                .child(
                    div()
                        .text_sm()
                        .text_color(if disabled {
                            theme::muted()
                        } else {
                            theme::text()
                        })
                        .truncate()
                        .child(title),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme::muted())
                        .truncate()
                        .child(detail),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_gui::{EntityInputHandler as _, Focusable as _};
    #[test]
    fn directory_intent_preserves_paths_and_rejects_copied_inputs() {
        for path in ["/remote/Case/雪 work", "~", "~/Work"] {
            let dir = Reference::Directory(path.into());
            assert_eq!(dir.token(), format!("dir:{path}"));
            let (_, cwd, inputs) = freeze(&[&dir]).unwrap();
            assert_eq!(cwd.as_deref(), Some(path));
            assert_eq!(inputs, [] as [VolumeInput; 0]);
            assert!(freeze(&[&dir, &dir]).is_err());
            for input in [
                Reference::Folder("/copy".into()),
                Reference::Git {
                    repository: "https://host/repo".into(),
                    branch: "main".into(),
                    commit: String::new(),
                },
            ] {
                assert!(freeze(&[&dir, &input]).is_err());
                assert!(freeze(&[&input, &dir]).is_err());
            }
        }
        for path in ["relative", "~user", ""] {
            assert!(freeze(&[&Reference::Directory(path.into())]).is_err());
        }
    }

    #[ev_gui::test]
    fn directory_mentions_use_live_identity_and_pin_the_selected_client(
        cx: &mut ev_gui::TestAppContext,
    ) {
        let (draft, cx) = cx.add_window_view(|_, cx| NewSession::new(Vec::new(), cx));
        let submitted = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let captured = submitted.clone();
        let _subscription = draft.update(cx, |_, cx| {
            cx.subscribe(&draft, move |_, _, submit: &Submit, _| {
                captured.borrow_mut().push(submit.clone());
            })
        });
        for local in [true, false] {
            draft.update_in(cx, |draft, window, cx| {
                draft.places = places(&["chosen", "other"], local);
                draft.selected = 0;
                draft
                    .editor
                    .update(cx, |e, cx| e.set_text("Inspect @dir:~/Case/雪", cx));
                assert_eq!(draft.results(cx)[0].token(), "dir:~/Case/雪");
                // raw text remains a general first message, not authoritative cwd.
                draft.submit(cx);
                draft.rejected(cx);
                draft.choose(cx);
                assert_eq!(draft.editor.read(cx).mentions().len(), 1);
                draft.select_machine("other", cx);
                assert_eq!(draft.selected, 0);
                draft.editor.update(cx, |e, cx| {
                    e.set_text("Inspect @", cx);
                });
                assert!(draft.insert(Reference::Directory("~/Replacement work".into()), cx));
                draft.editor.update(cx, |e, cx| {
                    e.replace_text_in_range(None, " @", window, cx);
                });
                assert!(!draft.insert(Reference::Directory("/second".into()), cx));
                assert!(!draft.insert(Reference::Folder("/copy".into()), cx));
                assert!(draft.insert(project("Group"), cx));
                draft.submit(cx);
                draft.rejected(cx);
            });
        }
        let submitted = submitted.borrow();
        assert_eq!(submitted.len(), 4);
        for pair in submitted.as_chunks::<2>().0 {
            assert!(pair[0].create.general);
            assert_eq!(pair[0].create.cwd, "");
            let submit = &pair[1];
            assert_eq!(submit.machine, "chosen");
            assert!(format!("{:?}", submit.client).contains("/chosen"));
            assert_eq!(submit.create.cwd, "~/Replacement work");
            assert!(!submit.create.general);
            assert!(submit.create.project_id.is_some());
            assert_eq!(submit.inputs, [] as [VolumeInput; 0]);
            assert!(submit.first.text.contains("@dir:~/Replacement work"));
        }
    }

    #[ev_gui::test]
    fn inline_directory_acceptance_closes_context_forms(cx: &mut ev_gui::TestAppContext) {
        let draft = cx.new(|cx| NewSession::new(Vec::new(), cx));
        let submissions = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let captured = submissions.clone();
        let _subscription = draft.update(cx, |_, cx| {
            cx.subscribe(&draft, move |_, _, submit: &Submit, _| {
                captured.borrow_mut().push(submit.clone());
            })
        });
        for git in [false, true] {
            for keyboard in [false, true] {
                draft.update(cx, |draft, cx| {
                    draft.places = places(&["selected"], false);
                    draft.editor.update(cx, |e, cx| e.set_text("Inspect @", cx));
                    if git {
                        draft.open_git(cx);
                    } else {
                        draft.open_directory(cx);
                    }
                    draft
                        .editor
                        .update(cx, |e, cx| e.set_text("Inspect @dir:~/work", cx));
                    if keyboard {
                        draft.highlighted = 0;
                        draft.choose(cx);
                    } else {
                        // the mouse picker accepts through this same insertion path.
                        let reference = draft.results(cx)[0].clone();
                        assert!(draft.insert(reference, cx));
                    }
                    assert!(!draft.directory.open);
                    assert!(!draft.git.open);
                    assert!(matches!(draft.focus, Focus::Prompt));
                    assert_eq!(draft.editor.read(cx).mentions().len(), 1);
                    draft.submit(cx);
                    assert!(draft.pending);
                    draft.rejected(cx);
                });
            }
        }
        let submissions = submissions.borrow();
        assert_eq!(submissions.len(), 4);
        for submit in submissions.iter() {
            assert_eq!(submit.create.cwd, "~/work");
            assert!(!submit.create.general);
            assert_eq!(submit.inputs, [] as [VolumeInput; 0]);
        }
    }

    #[ev_gui::test]
    fn submission_rejects_conflicting_live_directory_inputs(cx: &mut ev_gui::TestAppContext) {
        let draft = cx.new(|cx| NewSession::new(Vec::new(), cx));
        draft.update(cx, |draft, cx| {
            draft.places = places(&["selected"], false);
            draft.editor.update(cx, |e, cx| e.set_text("Inspect @", cx));
            assert!(draft.insert(Reference::Directory("~/work".into()), cx));
            // bypass insertion validation to exercise the final submission guard.
            draft
                .references
                .insert("conflict".into(), Reference::Folder("/copy".into()));
            draft.editor.update(cx, |e, cx| {
                let end = e.text().len();
                e.insert_mention(end..end, "folder:copy", "conflict".into(), cx);
            });
            draft.submit(cx);
            assert!(!draft.pending);
            assert!(
                draft
                    .error
                    .as_deref()
                    .unwrap()
                    .contains("cannot use copied inputs")
            );
        });
    }

    #[ev_gui::test]
    fn switching_context_forms_retains_fields_without_blocking_submission(
        cx: &mut ev_gui::TestAppContext,
    ) {
        let draft = cx.new(|cx| NewSession::new(Vec::new(), cx));
        draft.update(cx, |draft, cx| {
            draft.places = places(&["selected"], false);
            draft.editor.update(cx, |e, cx| e.set_text("Inspect @", cx));
            draft.open_directory(cx);
            draft
                .directory
                .path
                .update(cx, |e, cx| e.set_text("~/kept path", cx));
            draft
                .editor
                .update(cx, |e, cx| e.set_text("Inspect @repo:", cx));
            // mirror the deferred editor observer after editing the prompt.
            draft.dismissed = false;
            assert!(draft.picking(cx));
            draft.highlighted = draft.choice_count(cx) - 1;
            draft.choose(cx);
            assert!(draft.git.open);
            assert!(!draft.directory.open);
            assert_eq!(draft.directory.path.read(cx).text(), "~/kept path");
            draft
                .git
                .repository
                .update(cx, |e, cx| e.set_text("https://host/repo", cx));
            draft.git.branch.update(cx, |e, cx| e.set_text("main", cx));
            draft.add_git(cx);
            assert!(!draft.git.open);
            draft.submit(cx);
            assert!(draft.pending, "an inactive form must not block sending");
            draft.rejected(cx);

            draft.editor.update(cx, |e, cx| e.set_text("Inspect @", cx));
            draft.open_git(cx);
            draft
                .git
                .repository
                .update(cx, |e, cx| e.set_text("https://host/kept", cx));
            draft
                .editor
                .update(cx, |e, cx| e.set_text("Inspect @dir:", cx));
            draft.dismissed = false;
            assert!(draft.picking(cx));
            draft.highlighted = draft.results(cx).len()
                + usize::from(draft.action_offered(ContextAction::Folder, cx));
            draft.choose(cx);
            assert!(draft.directory.open);
            assert!(!draft.git.open);
            assert_eq!(draft.git.repository.read(cx).text(), "https://host/kept");
            draft.add_directory(cx);
            assert!(!draft.directory.open);
            draft.submit(cx);
            assert!(draft.pending, "an inactive form must not block sending");
        });
    }

    #[ev_gui::test]
    fn directory_form_retains_edits_for_same_query_and_prefills_new_query(
        cx: &mut ev_gui::TestAppContext,
    ) {
        let (draft, cx) = cx.add_window_view(|_, cx| NewSession::new(Vec::new(), cx));
        cx.update(|_, cx| cx.bind_keys(crate::editor::bindings()));
        draft.update(cx, |draft, cx| {
            draft
                .editor
                .update(cx, |e, cx| e.set_text("Inspect @dir:~/Work", cx));
            draft.open_directory(cx);
            assert_eq!(draft.directory.path.read(cx).text(), "~/Work");
            draft
                .directory
                .path
                .update(cx, |e, cx| e.set_text("~/Work/雪 project", cx));
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("escape");
        draft.update(cx, |draft, cx| {
            assert!(!draft.directory.open);
            draft.open_directory(cx);
            assert_eq!(draft.directory.path.read(cx).text(), "~/Work/雪 project");
            draft.close_directory(cx);
            draft
                .editor
                .update(cx, |e, cx| e.set_text("Inspect @dir:~/Other", cx));
            draft.open_directory(cx);
            assert_eq!(draft.directory.path.read(cx).text(), "~/Other");
            draft.close_directory(cx);
            draft.places = places(&["selected", "other"], false);
            draft.select_machine("other", cx);
            assert_eq!(draft.selected, 1);
            assert_eq!(draft.directory.path.read(cx).text(), "");
            draft.open_directory(cx);
            assert_eq!(draft.directory.path.read(cx).text(), "~/Other");
            draft.close_directory(cx);
            draft.editor.update(cx, |e, cx| e.set_text("", cx));
            let Reference::Project(group) = project("Group") else {
                unreachable!();
            };
            draft.seed_project("selected", group, cx);
            assert_eq!(draft.selected, 0);
            assert_eq!(draft.directory.path.read(cx).text(), "");
            draft
                .editor
                .update(cx, |e, cx| e.set_text("Inspect @dir:~/Other", cx));
            draft.open_directory(cx);
            assert_eq!(draft.directory.path.read(cx).text(), "~/Other");
        });
    }

    #[ev_gui::test]
    fn directory_form_keyboard_retains_path_and_blocks_submission(cx: &mut ev_gui::TestAppContext) {
        let (draft, cx) = cx.add_window_view(|_, cx| NewSession::new(Vec::new(), cx));
        cx.update(|_, cx| cx.bind_keys(crate::editor::bindings()));
        draft.update(cx, |draft, cx| {
            draft.editor.update(cx, |e, cx| e.set_text("Inspect @", cx));
            draft.places = places(&["selected", "other"], false);
            draft.open_directory(cx);
            assert!(draft.has_draft(cx));
            draft.select_machine("other", cx);
            assert_eq!(
                draft.selected, 0,
                "an unconfirmed path also pins the server"
            );
            draft.submit(cx);
            assert!(
                !draft.pending,
                "the main composer cannot bypass the open form"
            );
        });
        cx.run_until_parked();
        cx.simulate_input("relative");
        cx.simulate_keystrokes("enter");
        draft.update(cx, |draft, cx| {
            assert!(draft.directory.open);
            assert!(draft.directory.error.is_some());
            assert_eq!(draft.directory.path.read(cx).text(), "relative");
            draft
                .directory
                .path
                .update(cx, |e, cx| e.set_text("~/Case/雪 work", cx));
        });
        cx.simulate_keystrokes("escape");
        draft.update(cx, |draft, cx| {
            assert!(!draft.directory.open);
            assert_eq!(draft.editor.read(cx).text(), "Inspect @");
            draft.open_directory(cx);
            assert_eq!(draft.directory.path.read(cx).text(), "~/Case/雪 work");
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        draft.update(cx, |draft, cx| {
            assert!(!draft.directory.open);
            assert_eq!(draft.editor.read(cx).mentions().len(), 1);
            assert!(draft.editor.read(cx).text().contains("@dir:~/Case/雪 work"));
            draft.editor.update(cx, |e, cx| e.set_text("Inspect", cx));
            draft.open_directory(cx);
            draft.add_directory(cx);
            assert!(draft.directory.open, "missing range must retain the form");
            assert!(draft.error.as_deref().unwrap().contains("context changed"));
        });
    }

    fn places(machines: &[&str], local: bool) -> Vec<Place> {
        machines
            .iter()
            .map(|machine| Place {
                machine: (*machine).into(),
                local,
                client: Client::new(
                    ev_client::Endpoint::Socket(format!("/{machine}").into()),
                    "test",
                ),
            })
            .collect()
    }

    fn project(name: &str) -> Reference {
        Reference::Project(WorkProject {
            archived: false,
            id: ev_client::new_input_id(),
            name: name.into(),
            description: None,
        })
    }

    #[ev_gui::test]
    fn empty_session_pastes_screenshots_into_the_real_composer(cx: &mut ev_gui::TestAppContext) {
        let (draft, cx) = cx.add_window_view(|_, cx| NewSession::new(Vec::new(), cx));
        cx.update(|_, cx| {
            cx.bind_keys(crate::editor::bindings());
            crate::shortcuts::init(cx);
        });
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgba8(8, 6)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        let image = ev_gui::Image::from_bytes(ev_gui::ImageFormat::Png, bytes.into_inner());
        cx.write_to_clipboard(ev_gui::ClipboardItem::new_image(&image));
        cx.update(|window, cx| {
            window.draw(cx).clear();
            draft
                .read(cx)
                .editor
                .read(cx)
                .focus_handle(cx)
                .focus(window);
        });
        cx.simulate_keystrokes("cmd-v");
        cx.run_until_parked();
        draft.update(cx, |draft, cx| {
            assert!(draft.has_draft(cx), "an image-only draft must be retained");
            assert_eq!(draft.editor.read(cx).text(), "");
        });
        cx.update(|window, cx| window.draw(cx).clear());
        assert!(cx.debug_bounds("composer-field").is_some());
        assert!(cx.debug_bounds("composer-send-button").is_some());
        let submitted = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let captured = submitted.clone();
        let _subscription = cx.update(|_, cx| {
            cx.subscribe(&draft, move |_, submit: &Submit, _| {
                captured.borrow_mut().push(submit.clone());
            })
        });
        draft.update(cx, |draft, cx| {
            draft.places = places(&["local"], true);
            draft.session.update(cx, |session, cx| {
                session.pick_model("codex".into(), "picked-model".into(), cx);
                session.pick(crate::composer::Picker::Effort, "high".into(), cx);
            });
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            cx.run_until_parked();
            if draft.update(cx, |draft, cx| {
                draft.session.read(cx).initial_images().is_ok()
            }) {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "local image was not prepared"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        draft.update(cx, NewSession::submit);
        cx.run_until_parked();
        let submitted = submitted.borrow();
        assert_eq!(submitted.len(), 1);
        let submit = &submitted[0];
        assert!(submit.first.text.is_empty(), "image-only input is valid");
        assert_eq!(submit.images.len(), 1);
        assert_eq!(submit.create.provider, "codex");
        assert_eq!(submit.create.model, "picked-model");
        assert_eq!(submit.create.effort, "high");
        draft.update(cx, |draft, cx| {
            assert_eq!(submit.composer, draft.session);
            assert_eq!(submit.composer.read(cx).composer_editor(), draft.editor);
        });
    }

    #[ev_gui::test]
    fn saved_draft_keeps_project_directory_and_copied_inputs(cx: &mut ev_gui::TestAppContext) {
        cx.update(|cx| {
            cx.bind_keys(crate::editor::bindings());
            cx.bind_keys(crate::file_editor::bindings());
            cx.bind_keys(crate::draft_editor::bindings());
        });
        for directory in [false, true] {
            let (draft, cx) = cx.add_window_view(|_, cx| NewSession::new(Vec::new(), cx));
            let submitted = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
            let captured = submitted.clone();
            let _subscription = cx.update(|_, cx| {
                cx.subscribe(&draft, move |_, submit: &Submit, _| {
                    captured.borrow_mut().push(submit.clone());
                })
            });
            let group = project("Research");
            let Reference::Project(group_info) = &group else {
                unreachable!()
            };
            let project_id = group_info.id.clone();
            draft.update_in(cx, |draft, window, cx| {
                draft.places = places(&["selected", "other"], false);
                draft.editor.update(cx, |e, cx| e.set_text("Inspect @", cx));
                assert!(draft.insert(group, cx));
                let contexts = if directory {
                    vec![Reference::Directory("~/Case/雪 work".into())]
                } else {
                    vec![
                        Reference::Git {
                            repository: "https://host/repo.git".into(),
                            branch: "main".into(),
                            commit: "123456789abcdef".into(),
                        },
                        Reference::Folder("/Case/雪 copy".into()),
                    ]
                };
                for reference in contexts {
                    draft.editor.update(cx, |e, cx| {
                        e.replace_text_in_range(None, "@", window, cx);
                    });
                    assert!(draft.insert(reference, cx));
                }
                draft
                    .editor
                    .update(cx, |_, cx| cx.emit(EditorEvent::EditDraft));
            });
            cx.run_until_parked();
            draft.read_with(cx, |draft, cx| assert!(draft.editing_draft(cx)));
            cx.simulate_keystrokes("cmd-enter");
            draft.read_with(cx, |draft, cx| assert!(!draft.editing_draft(cx)));
            draft.update(cx, NewSession::submit);
            let submitted = submitted.borrow();
            assert_eq!(submitted.len(), 1);
            let submit = &submitted[0];
            assert_eq!(submit.create.project_id.as_ref(), Some(&project_id));
            if directory {
                assert_eq!(submit.create.cwd, "~/Case/雪 work");
                assert!(!submit.create.general);
                assert_eq!(submit.inputs, [] as [VolumeInput; 0]);
            } else {
                assert_eq!(submit.create.cwd, "");
                assert_eq!(submit.inputs.len(), 2);
                assert_eq!(submit.inputs[0].repository, "https://host/repo.git");
                assert_eq!(submit.inputs[0].branch, "main");
                assert_eq!(submit.inputs[0].commit, "123456789abcdef");
                assert_eq!(submit.inputs[1].directory, "/Case/雪 copy");
            }
            draft.update(cx, |draft, cx| {
                draft.rejected(cx);
                draft.select_machine("other", cx);
                assert_eq!(
                    draft.selected, 0,
                    "saved references still pin the executing server"
                );
            });
        }
    }

    #[ev_gui::test]
    fn empty_session_restores_composer_focus_after_closing_the_draft(
        cx: &mut ev_gui::TestAppContext,
    ) {
        let (draft, cx) = cx.add_window_view(|_, cx| NewSession::new(Vec::new(), cx));
        cx.update(|window, cx| {
            window.draw(cx).clear();
        });
        draft.update(cx, |draft, cx| {
            draft
                .editor
                .update(cx, |_, cx| cx.emit(EditorEvent::EditDraft));
        });
        cx.run_until_parked();
        draft.update(cx, |draft, cx| {
            assert!(draft.editing_draft(cx));
            assert!(draft.close_draft(cx));
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear();
            assert!(!draft.read(cx).editing_draft(cx));
            assert!(
                draft
                    .read(cx)
                    .editor
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window)
            );
        });
    }

    #[ev_gui::test]
    fn project_seeding_clears_context_from_previous_server(cx: &mut ev_gui::TestAppContext) {
        let (draft, cx) = cx.add_window_view(|_, cx| NewSession::new(Vec::new(), cx));
        draft.update(cx, |draft, cx| {
            draft.places = places(&["a", "b"], false);
            draft.catalog = vec![project("Only on A")];
            let Reference::Project(selected) = project("Only on B") else {
                unreachable!()
            };
            draft.seed_project("b", selected, cx);
            assert_eq!(draft.selected, 1);
            assert!(draft.catalog.is_empty());
        });
        cx.run_until_parked();
        draft.update(cx, |draft, _| {
            assert!(
                draft.catalog.is_empty(),
                "a failed load must not restore A's catalog"
            );
            assert!(draft.error.is_some());
        });
    }

    #[ev_gui::test]
    fn long_prompt_keeps_footer_visible_and_escape_retains_draft(cx: &mut ev_gui::TestAppContext) {
        let (draft, cx) = cx.add_window_view(|_, cx| NewSession::new(Vec::new(), cx));
        cx.update(|_, cx| {
            cx.bind_keys(crate::editor::bindings());
            crate::shortcuts::init(cx);
        });
        draft.update(cx, |draft, cx| {
            draft.editor.update(cx, |e, cx| {
                e.set_text(&format!("{}@", "A long prompt line\n".repeat(200)), cx);
            });
            draft.focus = Focus::Prompt;
        });
        cx.update(|window, cx| {
            window.draw(cx).clear();
            window.draw(cx).clear();
        });
        let text = cx.debug_bounds("composer-text").unwrap();
        let send = cx.debug_bounds("composer-send-button").unwrap();
        assert!(text.size.height <= px(220.));
        cx.update(|window, _| assert!(send.bottom() <= window.viewport_size().height));
        cx.simulate_keystrokes("escape");
        draft.update(cx, |draft, cx| {
            assert!(!draft.picking(cx));
            assert!(draft.has_draft(cx));
        });
        cx.simulate_keystrokes("cmd-up");
        cx.update(|window, cx| {
            window.draw(cx).clear();
            window.draw(cx).clear();
        });
        cx.simulate_keystrokes("tab");
        cx.update(|window, cx| {
            window.draw(cx).clear();
            assert!(
                draft
                    .read(cx)
                    .session
                    .read(cx)
                    .initial_send_focus()
                    .is_focused(window)
            );
        });
    }

    #[ev_gui::test]
    fn git_form_tab_moves_between_fields(cx: &mut ev_gui::TestAppContext) {
        #[derive(Debug, PartialEq)]
        enum Stop {
            Field(usize),
            Control(usize),
        }
        let (draft, cx) = cx.add_window_view(|_, cx| NewSession::new(Vec::new(), cx));
        cx.update(|_, cx| cx.bind_keys(crate::editor::bindings()));
        draft.update(cx, |draft, cx| {
            draft.git.open = true;
            draft.git.pin_open = true;
            draft.focus = Focus::Git;
            cx.notify();
        });
        cx.update(|window, cx| {
            window.draw(cx).clear();
            window.draw(cx).clear();
        });
        let focused = |cx: &mut ev_gui::VisualTestContext| {
            cx.update(|window, cx| {
                window.draw(cx).clear();
                let git = &draft.read(cx).git;
                git.editors()
                    .iter()
                    .position(|e| e.read(cx).focus_handle(cx).is_focused(window))
                    .map(Stop::Field)
                    .or_else(|| {
                        git.controls
                            .iter()
                            .position(|h| h.is_focused(window))
                            .map(Stop::Control)
                    })
            })
        };
        // repository, branch, then the actions; the optional pin comes last.
        let (add, cancel, pin) = (Stop::Control(1), Stop::Control(2), Stop::Control(0));
        assert_eq!(focused(cx), Some(Stop::Field(0)));
        for (key, expected) in [
            ("tab", Stop::Field(1)),
            ("tab", add),
            ("tab", cancel),
            ("tab", pin),
            ("tab", Stop::Field(2)),
            ("shift-tab", Stop::Control(0)),
            ("shift-tab", Stop::Control(2)),
        ] {
            cx.simulate_keystrokes(key);
            assert_eq!(focused(cx), Some(expected), "after {key}");
        }
        // Cancel works without a mouse.
        cx.update(|window, cx| {
            window.dispatch_event(
                ev_gui::PlatformInput::KeyUp(ev_gui::KeyUpEvent {
                    keystroke: ev_gui::Keystroke::parse("enter").unwrap(),
                }),
                cx,
            );
            assert!(!draft.read(cx).git.open);
        });
    }

    #[ev_gui::test]
    fn typed_repository_prefills_its_default_branch_unless_one_is_typed(
        cx: &mut ev_gui::TestAppContext,
    ) {
        let remote = remote::fixture("trunk");
        let path = remote.path().to_str().unwrap().to_owned();
        let (draft, cx) = cx.add_window_view(|_, cx| NewSession::new(Vec::new(), cx));
        let settle = |cx: &mut ev_gui::VisualTestContext| {
            cx.run_until_parked();
            cx.executor().advance_clock(BRANCH_LOOKUP_DELAY);
            cx.run_until_parked();
        };
        let branch = |cx: &mut ev_gui::VisualTestContext| {
            draft.read_with(cx, |draft, cx| draft.git.branch.read(cx).text().to_owned())
        };
        draft.update(cx, |draft, cx| {
            draft
                .editor
                .update(cx, |e, cx| e.set_text("Inspect @git", cx));
            draft.open_git(cx);
            draft
                .git
                .repository
                .update(cx, |e, cx| e.set_text(&path, cx));
        });
        settle(cx);
        assert_eq!(branch(cx), "trunk");

        draft.update(cx, |draft, cx| {
            draft.git.branch.update(cx, |e, cx| e.set_text("", cx));
            // new field text for the same remote, so the lookup would succeed.
            let other = format!(" {path}");
            draft
                .git
                .repository
                .update(cx, |e, cx| e.set_text(&other, cx));
        });
        cx.run_until_parked();
        draft.update(cx, |draft, cx| {
            draft.git.branch.update(cx, |e, cx| e.set_text("mine", cx));
        });
        settle(cx);
        assert_eq!(branch(cx), "mine", "a typed branch wins over the lookup");
    }

    #[ev_gui::test]
    fn tab_accepts_context_and_otherwise_focuses_send(cx: &mut ev_gui::TestAppContext) {
        let (draft, cx) = cx.add_window_view(|_, cx| NewSession::new(Vec::new(), cx));
        cx.update(|_, cx| {
            cx.bind_keys(crate::editor::bindings());
            crate::shortcuts::init(cx);
        });
        for text in ["Prompt", "Prompt @"] {
            draft.update(cx, |draft, cx| {
                draft.catalog = vec![project("Research")];
                draft.editor.update(cx, |e, cx| e.set_text(text, cx));
                draft.focus_prompt(cx);
            });
            cx.update(|window, cx| {
                window.draw(cx).clear();
                window.draw(cx).clear();
            });
            cx.simulate_keystrokes("tab");
            cx.update(|window, cx| {
                window.draw(cx).clear();
                window.draw(cx).clear();
                if text.ends_with('@') {
                    assert_eq!(draft.read(cx).editor.read(cx).mentions().len(), 1);
                    assert!(
                        draft
                            .read(cx)
                            .editor
                            .read(cx)
                            .focus_handle(cx)
                            .is_focused(window)
                    );
                } else {
                    assert!(
                        draft
                            .read(cx)
                            .session
                            .read(cx)
                            .initial_send_focus()
                            .is_focused(window)
                    );
                }
            });
        }
    }

    #[ev_gui::test]
    fn git_query_accepts_git_and_unknown_query_never_submits(cx: &mut ev_gui::TestAppContext) {
        let (draft, cx) = cx.add_window_view(|_, cx| NewSession::new(Vec::new(), cx));
        cx.update(|_, cx| {
            cx.bind_keys(crate::editor::bindings());
            crate::shortcuts::init(cx);
        });
        draft.update(cx, |draft, cx| {
            draft
                .editor
                .update(cx, |e, cx| e.set_text("Inspect @git", cx));
            draft.focus_prompt(cx);
        });
        cx.update(|window, cx| {
            window.draw(cx).clear();
            window.draw(cx).clear();
        });
        cx.simulate_keystrokes("enter");
        draft.update(cx, |draft, cx| {
            assert!(draft.git.open);
            assert!(!draft.directory.open);
            draft.git.open = false;
            draft.dismissed = false;
            draft
                .editor
                .update(cx, |e, cx| e.set_text("Inspect @no-match", cx));
            assert_eq!(draft.choice_count(cx), 0);
        });
    }

    fn recent_repository() -> repositories::Repository {
        let mut session = crate::root::fixture::session(0);
        session.volume = Some(ev_protocol::SessionVolume {
            inputs: vec![VolumeInput {
                repository: "https://github.com/cirocosta/ev".into(),
                branch: "main".into(),
                commit: "a".repeat(40),
                ..Default::default()
            }],
            ..Default::default()
        });
        repositories::recent(vec![session]).pop().unwrap()
    }

    #[ev_gui::test]
    fn escape_with_external_focus_closes_form_despite_matching_history(
        cx: &mut ev_gui::TestAppContext,
    ) {
        let (draft, cx) = cx.add_window_view(|_, cx| NewSession::new(Vec::new(), cx));
        cx.update(|window, cx| {
            let external = cx.focus_handle();
            window.focus(&external);
            draft.update(cx, |draft, cx| {
                draft.repositories = vec![recent_repository()];
                draft.git.open = true;
                draft.git.suggestions = true;
                assert!(!draft.repository_results(cx).is_empty());
                assert!(draft.dismiss_layer(window, cx));
                assert!(!draft.git.open);
            });
        });
    }

    #[ev_gui::test]
    fn repository_suggestion_prefills_branch_without_adding_or_reusing_pin(
        cx: &mut ev_gui::TestAppContext,
    ) {
        let (draft, cx) = cx.add_window_view(|_, cx| NewSession::new(Vec::new(), cx));
        cx.update(|_, cx| cx.bind_keys(crate::editor::bindings()));
        draft.update(cx, |draft, cx| {
            draft.repositories = vec![recent_repository()];
            draft
                .editor
                .update(cx, |e, cx| e.set_text("Inspect @ev", cx));
            draft.choose(cx);
            assert!(draft.git.open);
            assert_eq!(draft.git.branch.read(cx).text(), "main");
            assert_eq!(draft.git.commit.read(cx).text(), "");
            assert_eq!(draft.editor.read(cx).mentions(), []);
            draft
                .git
                .repository
                .update(cx, |e, cx| e.set_text("ciro", cx));
            draft.focus = Focus::Git;
        });
        cx.update(|window, cx| {
            window.draw(cx).clear();
            window.draw(cx).clear();
        });
        cx.simulate_keystrokes("tab");
        cx.update(|window, cx| {
            window.draw(cx).clear();
            window.draw(cx).clear();
            let view = draft.read(cx);
            assert_eq!(
                view.git.repository.read(cx).text(),
                "https://github.com/cirocosta/ev"
            );
            assert!(view.git.branch.read(cx).focus_handle(cx).is_focused(window));
            assert_eq!(view.editor.read(cx).mentions(), []);
        });
        draft.update(cx, |draft, cx| {
            draft.add_git(cx);
            let live: Vec<_> = draft
                .editor
                .read(cx)
                .mentions()
                .iter()
                .filter_map(|m| draft.references.get(&m.key))
                .collect();
            let (_, _, inputs) = freeze(&live).unwrap();
            assert_eq!(
                inputs[0].name, "ev",
                "display identity must not change checkout paths"
            );
            assert_eq!(inputs[0].commit, "");
            assert!(
                draft
                    .editor
                    .read(cx)
                    .text()
                    .contains("@repo:cirocosta/ev#main")
            );
        });
    }

    #[ev_gui::test]
    fn catalog_refresh_preserves_highlighted_identity(cx: &mut ev_gui::TestAppContext) {
        let (draft, cx) = cx.add_window_view(|_, cx| NewSession::new(Vec::new(), cx));
        draft.update(cx, |draft, cx| {
            let research = project("Research");
            draft.catalog = vec![research.clone()];
            draft.editor.update(cx, |e, cx| e.set_text("Inspect @", cx));
            let before = draft.choice_keys(cx).get(draft.highlighted).cloned();
            draft.set_catalog(
                vec![project("Other"), research],
                vec![recent_repository()],
                cx,
            );
            assert_eq!(
                draft.choice_keys(cx).get(draft.highlighted),
                before.as_ref()
            );
            draft.set_catalog(vec![project("Other")], vec![], cx);
            assert!(draft.choice_keys(cx).get(draft.highlighted).is_none());
            draft.choose(cx);
            assert_eq!(draft.editor.read(cx).mentions(), []);

            let action = ContextAction::Directory.label();
            draft.highlighted = draft
                .choice_keys(cx)
                .iter()
                .position(|key| key == action)
                .unwrap();
            draft.set_catalog(
                vec![project("Research"), project("Other")],
                vec![recent_repository()],
                cx,
            );
            draft.choose(cx);
            assert!(
                draft.directory.open,
                "catalog refresh keeps the chosen action"
            );
        });
    }

    #[ev_gui::test]
    fn repository_refresh_preserves_endpoint_or_requires_new_selection(
        cx: &mut ev_gui::TestAppContext,
    ) {
        let (draft, cx) = cx.add_window_view(|_, cx| NewSession::new(Vec::new(), cx));
        draft.update(cx, |draft, cx| {
            let first = recent_repository();
            let mut other = first.clone();
            other.endpoint = "git@work-alias:owner/other".into();
            draft.repositories = vec![first.clone(), other.clone()];
            draft
                .editor
                .update(cx, |e, cx| e.set_text("Inspect @git", cx));
            draft.open_git(cx);
            draft.git.highlighted = 1;
            draft.set_catalog(vec![], vec![other.clone(), first.clone()], cx);
            assert_eq!(
                draft.repository_results(cx)[draft.git.highlighted].endpoint,
                other.endpoint
            );
            draft.set_catalog(vec![], vec![first], cx);
            assert!(!draft.accept_repository(cx));
            draft.git_event(0, &EditorEvent::Send, cx);
            assert!(draft.git.error.is_none());
            assert_eq!(draft.editor.read(cx).mentions(), []);
            assert_eq!(draft.git.repository.read(cx).text(), "");
        });
    }

    #[ev_gui::test]
    fn exact_repository_match_precedes_frequent_substring_matches(cx: &mut ev_gui::TestAppContext) {
        let (draft, cx) = cx.add_window_view(|_, cx| NewSession::new(Vec::new(), cx));
        draft.update(cx, |draft, cx| {
            let sessions = (0..20)
                .map(|i| {
                    let mut session = crate::root::fixture::session(i);
                    let name = if i == 19 {
                        "ev".into()
                    } else {
                        format!("ev-{i}")
                    };
                    session.volume = Some(ev_protocol::SessionVolume {
                        inputs: vec![VolumeInput {
                            repository: format!("https://host/owner/{name}"),
                            branch: "main".into(),
                            ..Default::default()
                        }],
                        ..Default::default()
                    });
                    session
                })
                .collect();
            draft.repositories = repositories::recent(sessions);
            draft
                .editor
                .update(cx, |e, cx| e.set_text("Inspect @ev", cx));
            assert!(draft.results(cx)[0].token().contains("owner/ev#main"));
            draft
                .git
                .repository
                .update(cx, |e, cx| e.set_text("ev", cx));
            assert_eq!(
                draft.repository_results(cx)[0].endpoint,
                "https://host/owner/ev"
            );
        });
    }

    #[ev_gui::test]
    fn editing_and_removing_context_preserves_other_mentions(cx: &mut ev_gui::TestAppContext) {
        let (draft, cx) = cx.add_window_view(|_, cx| NewSession::new(Vec::new(), cx));
        cx.update(|window, cx| {
            draft.update(cx, |draft, cx| {
                draft.editor.update(cx, |e, cx| e.set_text("Inspect @", cx));
                assert!(draft.insert(project("Research"), cx));
                draft.add_context_at(window, cx);
                assert!(draft.insert(
                    Reference::Git {
                        repository: "https://github.com/cirocosta/ev".into(),
                        branch: "main".into(),
                        commit: String::new()
                    },
                    cx
                ));
                let mentions = draft.editor.read(cx).mentions().to_vec();
                let project = mentions[0].key.clone();
                let git = mentions[1].key.clone();
                draft.edit_reference(&git, cx);
                draft
                    .git
                    .branch
                    .update(cx, |e, cx| e.set_text("refine", cx));
                draft.add_git(cx);
                assert_eq!(draft.editor.read(cx).mentions().len(), 2);
                assert!(draft.editor.read(cx).text().contains("#refine"));
                draft.remove_reference(&project, cx);
                let live: Vec<_> = draft
                    .editor
                    .read(cx)
                    .mentions()
                    .iter()
                    .filter_map(|m| draft.references.get(&m.key))
                    .collect();
                let (project, _, inputs) = freeze(&live).unwrap();
                assert!(project.is_none());
                assert_eq!(inputs.len(), 1);
                assert_eq!(inputs[0].branch, "refine");
                assert_eq!(inputs[0].name, "ev");
            });
        });
    }

    #[ev_gui::test]
    fn setup_keeps_heading_stable_and_menu_inside_compact_window(cx: &mut ev_gui::TestAppContext) {
        let (draft, cx) = cx.add_window_view(|_, cx| NewSession::new(Vec::new(), cx));
        cx.simulate_resize(ev_gui::size(px(900.), px(750.)));
        cx.update(|window, cx| {
            window.draw(cx).clear();
            window.draw(cx).clear();
        });
        let before = cx.debug_bounds("new-session-heading").unwrap();
        draft.update(cx, |draft, cx| {
            draft
                .editor
                .update(cx, |e, cx| e.set_text("Inspect @git", cx));
            draft.open_git(cx);
        });
        cx.update(|window, cx| {
            window.draw(cx).clear();
            window.draw(cx).clear();
        });
        assert_eq!(
            cx.debug_bounds("new-session-heading").unwrap().top(),
            before.top()
        );
        draft.update(cx, |draft, cx| {
            draft.close_git(cx);
            draft.dismissed = false;
        });
        cx.simulate_resize(ev_gui::size(px(650.), px(400.)));
        cx.update(|window, cx| {
            window.draw(cx).clear();
            window.draw(cx).clear();
        });
        let menu = cx.debug_bounds("new-session-context-menu").unwrap();
        assert!(menu.top() >= px(0.) && menu.left() >= px(0.));
        assert!(
            menu.bottom() <= px(400.) && menu.right() <= px(650.),
            "{menu:?}"
        );
    }

    #[ev_gui::test]
    fn tab_leaves_setup_backwards_and_returns_without_a_trap(cx: &mut ev_gui::TestAppContext) {
        let (draft, cx) = cx.add_window_view(|_, cx| NewSession::new(Vec::new(), cx));
        cx.update(|_, cx| cx.bind_keys(crate::editor::bindings()));
        draft.update(cx, |draft, cx| {
            draft
                .editor
                .update(cx, |e, cx| e.set_text("Inspect @git", cx));
            draft.open_git(cx);
        });
        cx.update(|window, cx| {
            window.draw(cx).clear();
            window.draw(cx).clear();
        });
        cx.simulate_keystrokes("shift-tab");
        cx.update(|window, cx| {
            window.draw(cx).clear();
            assert!(!draft.read(cx).form_focus[0].contains_focused(window, cx));
        });
        cx.simulate_keystrokes("tab");
        cx.update(|window, cx| {
            window.draw(cx).clear();
            assert!(
                draft
                    .read(cx)
                    .git
                    .repository
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window)
            );
        });
    }

    #[ev_gui::test]
    fn initial_setup_focus_is_visible_after_a_tall_prompt(cx: &mut ev_gui::TestAppContext) {
        let (draft, cx) = cx.add_window_view(|_, cx| NewSession::new(Vec::new(), cx));
        cx.simulate_resize(ev_gui::size(px(650.), px(400.)));
        draft.update(cx, |draft, cx| {
            draft.editor.update(cx, |e, cx| {
                e.set_text(
                    &format!("{} @git", "Investigate this behavior\n".repeat(50)),
                    cx,
                );
            });
            draft.open_git(cx);
        });
        cx.update(|window, cx| {
            window.draw(cx).clear();
            window.draw(cx).clear();
            window.draw(cx).clear();
        });
        let field = cx.debug_bounds("new-session-repository").unwrap();
        assert!(
            field.top() >= px(0.) && field.bottom() <= px(400.),
            "{field:?}"
        );
    }

    #[ev_gui::test]
    fn compact_pin_and_actions_stay_reachable_by_keyboard(cx: &mut ev_gui::TestAppContext) {
        let (draft, cx) = cx.add_window_view(|_, cx| NewSession::new(Vec::new(), cx));
        cx.update(|_, cx| cx.bind_keys(crate::editor::bindings()));
        cx.simulate_resize(ev_gui::size(px(650.), px(400.)));
        draft.update(cx, |draft, cx| {
            draft
                .editor
                .update(cx, |e, cx| e.set_text("Inspect @git", cx));
            draft.open_git(cx);
            draft.git.pin_open = true;
        });
        for _ in 0..5 {
            cx.update(|window, cx| {
                window.draw(cx).clear();
                window.draw(cx).clear();
            });
            cx.simulate_keystrokes("tab");
        }
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear();
            window.draw(cx).clear();
        });
        let action = cx.debug_bounds("new-session-add-repository").unwrap();
        let card = cx.debug_bounds("new-session-git-form").unwrap();
        assert!(
            action.top() >= px(0.) && action.bottom() <= px(400.),
            "{action:?}"
        );
        assert!(
            action.bottom() <= card.bottom() - px(4.),
            "{action:?} outside {card:?}"
        );
        cx.simulate_keystrokes("escape");
        draft.update(cx, |draft, _| assert!(!draft.git.open));
    }

    #[ev_gui::test]
    fn git_validation_focuses_missing_branch_and_escape_clears_error(
        cx: &mut ev_gui::TestAppContext,
    ) {
        let (draft, cx) = cx.add_window_view(|_, cx| NewSession::new(Vec::new(), cx));
        cx.update(|_, cx| cx.bind_keys(crate::editor::bindings()));
        draft.update(cx, |draft, cx| {
            draft
                .editor
                .update(cx, |e, cx| e.set_text("Inspect @git", cx));
            draft.open_git(cx);
            draft.git.repository.update(cx, |e, cx| {
                e.set_text("https://github.com/cirocosta/ev", cx);
            });
            draft.add_git(cx);
        });
        cx.update(|window, cx| {
            window.draw(cx).clear();
            window.draw(cx).clear();
            assert!(
                draft
                    .read(cx)
                    .git
                    .branch
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window)
            );
        });
        cx.simulate_keystrokes("escape");
        draft.update(cx, |draft, cx| {
            assert!(!draft.git.open);
            assert!(draft.git.error.is_none());
            assert!(draft.error.is_none());
            assert_eq!(
                draft.git.repository.read(cx).text(),
                "https://github.com/cirocosta/ev"
            );
        });
    }

    #[ev_gui::test]
    fn enter_accepts_typed_suggestion_and_second_project_is_rejected(
        cx: &mut ev_gui::TestAppContext,
    ) {
        let (draft, cx) = cx.add_window_view(|_, cx| NewSession::new(Vec::new(), cx));
        cx.update(|_, cx| {
            cx.bind_keys(crate::editor::bindings());
            crate::shortcuts::init(cx);
        });
        draft.update(cx, |draft, cx| {
            draft.catalog = vec![project("Research")];
            draft
                .editor
                .update(cx, |e, cx| e.set_text("Investigate @", cx));
            draft.focus_prompt(cx);
        });
        cx.update(|window, cx| {
            window.draw(cx).clear();
            window.draw(cx).clear();
        });
        cx.simulate_keystrokes("enter");
        draft.update(cx, |draft, cx| {
            assert_eq!(draft.editor.read(cx).mentions().len(), 1);
            assert!(draft.editor.read(cx).text().contains("@project:Research"));
            draft.insert(project("Other"), cx);
            assert_eq!(draft.editor.read(cx).mentions().len(), 1);
            assert!(draft.error.as_ref().unwrap().contains("Only one project"));
            draft
                .editor
                .update(cx, |e, cx| e.set_text("Investigate @project:Research", cx));
            let live: Vec<_> = draft
                .editor
                .read(cx)
                .mentions()
                .iter()
                .filter_map(|m| draft.references.get(&m.key))
                .collect();
            assert_eq!(freeze(&live).unwrap().0, None);
        });
    }

    #[ev_gui::test]
    fn explicit_git_form_retains_invalid_fields_and_inserts_a_copy(
        cx: &mut ev_gui::TestAppContext,
    ) {
        use ev_gui::AppContext as _;
        let draft = cx.new(|cx| NewSession::new(Vec::new(), cx));
        draft.update(cx, |draft, cx| {
            draft.editor.update(cx, |e, cx| e.set_text("Inspect @", cx));
            draft.open_git(cx);
            draft
                .git
                .repository
                .update(cx, |e, cx| e.set_text("git@host:owner/app.git", cx));
            draft.add_git(cx);
            assert!(draft.git.open);
            assert!(draft.git.error.is_some());
            draft.git.branch.update(cx, |e, cx| e.set_text("main", cx));
            draft
                .git
                .commit
                .update(cx, |e, cx| e.set_text(&"A".repeat(40), cx));
            draft.add_git(cx);
            assert!(draft.git.open);
            draft
                .git
                .commit
                .update(cx, |e, cx| e.set_text(&"a".repeat(40), cx));
            draft.add_git(cx);
            assert!(!draft.git.open);
            let live: Vec<_> = draft
                .editor
                .read(cx)
                .mentions()
                .iter()
                .filter_map(|m| draft.references.get(&m.key))
                .collect();
            let (project, _, inputs) = freeze(&live).unwrap();
            assert!(project.is_none());
            assert_eq!(inputs.len(), 1);
            assert_eq!(inputs[0].repository, "git@host:owner/app.git");
            assert_eq!(inputs[0].branch, "main");
            assert_eq!(inputs[0].commit, "a".repeat(40));
        });
    }

    #[test]
    fn git_copy_identity_keeps_endpoint_and_branch_fields_distinct() {
        let first = Reference::Git {
            repository: "git@host:app#branch".into(),
            branch: "main".into(),
            commit: String::new(),
        };
        let second = Reference::Git {
            repository: "git@host:app".into(),
            branch: "branch#main".into(),
            commit: String::new(),
        };
        let (_, _, inputs) = freeze(&[&first, &second, &first]).unwrap();
        assert_eq!(inputs.len(), 2);
        assert_ne!(inputs[0].repository, inputs[1].repository);
    }

    #[ev_gui::test]
    fn rejected_handoff_retains_prompt_until_explicit_acceptance(cx: &mut ev_gui::TestAppContext) {
        use ev_gui::AppContext as _;
        let draft = cx.new(|cx| NewSession::new(Vec::new(), cx));
        draft.update(cx, |draft, cx| {
            draft.places = places(&["local"], true);
            draft
                .editor
                .update(cx, |e, cx| e.set_text("Keep this exact prompt", cx));
            draft.submit(cx);
            assert!(draft.pending);
            assert!(draft.has_draft(cx), "emitting Submit is not acceptance");
            draft.rejected(cx);
            assert!(!draft.pending);
            assert_eq!(draft.editor.read(cx).text(), "Keep this exact prompt");
            draft.submit(cx);
            draft.accepted(cx);
            assert!(!draft.pending);
            assert!(!draft.has_draft(cx));
        });
    }

    #[test]
    fn freezing_project_and_multiple_copies_uses_unique_safe_names() {
        let project = Reference::Project(WorkProject {
            archived: false,
            id: "project".into(),
            name: "Organization".into(),
            description: None,
        });
        let folder = Reference::Folder("/tmp/répo".into());
        let other = Reference::Folder("/tmp/other/répo".into());
        let (id, _, inputs) = freeze(&[&project, &folder, &other, &folder, &other]).unwrap();
        assert_eq!(id.as_deref(), Some("project"));
        assert_eq!(inputs.len(), 2);
        assert_eq!(inputs[0].name, "r-po");
        assert_eq!(inputs[1].name, "r-po-2");
        assert!(
            inputs
                .iter()
                .all(|input| ev_protocol::valid_input_name(&input.name, false))
        );
        assert_eq!(inputs[0].directory, "/tmp/répo");
        assert_eq!(inputs[1].directory, "/tmp/other/répo");
    }
    #[ev_gui::test]
    fn opening_and_editing_draft_only_retains_local_state(cx: &mut ev_gui::TestAppContext) {
        use ev_gui::AppContext as _;
        let draft = cx.new(|cx| NewSession::new(Vec::new(), cx));
        draft.update(cx, |draft, cx| {
            assert!(!draft.has_draft(cx));
            draft.editor.update(cx, |editor, cx| {
                editor.set_text("Please inspect @repository", cx);
            });
            assert!(draft.has_draft(cx));
            assert_eq!(draft.editor.read(cx).mentions(), []);
            draft.submit(cx);
            assert!(
                draft.has_draft(cx),
                "unreachable server must not erase the prompt"
            );
        });
    }
}
