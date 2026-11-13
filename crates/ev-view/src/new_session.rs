//! A retained prompt draft. Merely opening it never provisions server state.
use std::collections::{HashMap, HashSet};

use ev_client::{Client, Create, WorkProject};
use ev_gui::{
    App, Context, Entity, EventEmitter, FocusHandle, Subscription, Window, div, prelude::*, px,
};
use ev_protocol::{Input, VolumeInput};

use crate::{
    editor::{Editor, EditorEvent},
    page::Place,
    theme,
};

mod repositories;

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
            Self::Project(p) => p
                .description
                .as_deref()
                .unwrap_or("Organizes sessions; no repository implied"),
            Self::Git { repository, .. } => repository,
            Self::Directory(_) => {
                "Works in place on the selected machine; no copied inputs or managed outputs"
            }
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
    fn kind(&self) -> &'static str {
        match self {
            Self::Project(_) => "Projects",
            Self::Git { .. } => "Repositories (copies)",
            Self::Directory(_) => "Directory (in place)",
            Self::Folder(_) => "Folders (copies)",
        }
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
            Self::Folder => "Choose folder...",
            Self::Directory => "Use existing directory...",
            Self::Git => "Copy Git repository...",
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
    Send,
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
}

impl GitForm {
    fn new(cx: &mut App) -> Self {
        Self {
            open: false,
            error: None,
            suggestions: true,
            highlighted: 0,
            query: String::new(),
            repository: cx.new(|cx| {
                Editor::new("https://host/owner/repo.git or SSH endpoint", cx).single_line()
            }),
            branch: cx.new(|cx| Editor::new("Required branch", cx).single_line()),
            commit: cx.new(|cx| Editor::new("Optional full lowercase commit", cx).single_line()),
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
    send: FocusHandle,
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
        let send = session.read(cx).initial_send_focus();
        let git = GitForm::new(cx);
        for field in git.editors() {
            field.update(cx, |editor, _| editor.set_tab_stop(true));
        }
        let directory = cx.new(|cx| {
            Editor::new("~/work/repo or absolute path (spaces allowed)", cx).single_line()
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
            send,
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
                self.focus = Focus::Send;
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

    fn selection_key(&self, cx: &App) -> Option<String> {
        if let Some(reference) = self.results(cx).get(self.highlighted) {
            return Some(match reference {
                Reference::Project(p) => format!("project:{}", p.id),
                Reference::Git { repository, .. } => format!("git:{repository}"),
                _ => reference.token(),
            });
        }
        self.actions(cx)
            .get(self.highlighted.saturating_sub(self.results(cx).len()))
            .map(|a| a.label().into())
    }

    fn set_catalog(
        &mut self,
        catalog: Vec<Reference>,
        repositories: Vec<repositories::Repository>,
        cx: &mut Context<Self>,
    ) {
        let previous = self.selection_key(cx);
        let was_picking = self.picking(cx);
        self.catalog = catalog;
        self.repositories = repositories;
        if was_picking {
            self.highlighted = (0..self.choice_count(cx))
                .find(|index| {
                    let old = std::mem::replace(&mut self.highlighted, *index);
                    let key = self.selection_key(cx);
                    self.highlighted = old;
                    key.is_some() && key == previous
                })
                .unwrap_or(usize::MAX);
        }
    }

    fn select_reference(&mut self, reference: Reference, cx: &mut Context<Self>) {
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
        self.repositories
            .iter()
            .filter(|r| r.matches(&query))
            .take(5)
            .cloned()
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
        }
        let suggesting =
            self.git.open && self.git.suggestions && !self.repository_results(cx).is_empty();
        self.git
            .repository
            .update(cx, |e, _| e.set_suggesting(suggesting));
        cx.notify();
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
                if field == 0 && self.accept_repository(cx) => {}
            EditorEvent::Send | EditorEvent::Queue => self.add_git(cx),
            EditorEvent::Move(delta) if field == 0 => {
                let count = self.repository_results(cx).len();
                if count > 0 {
                    self.git.highlighted = if *delta < 0 {
                        (self.git.highlighted + count - 1) % count
                    } else {
                        (self.git.highlighted + 1) % count
                    };
                }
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

    fn repository_picker(&self, cx: &mut Context<Self>) -> ev_gui::Div {
        let mut picker = div().flex().flex_col().gap_1();
        for (index, repository) in self.repository_results(cx).into_iter().enumerate() {
            picker = picker.child(
                div()
                    .id(("repository-suggestion", index))
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .when(index == self.git.highlighted, |d| d.bg(theme::selected()))
                    .hover(|d| d.bg(theme::hover()))
                    .child(
                        div()
                            .text_sm()
                            .child(format!("{} · {}", repository.name, repository.branch)),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::muted())
                            .truncate()
                            .child(repository.endpoint.clone()),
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
            .take(8)
            .cloned()
            .collect();
        results.extend(
            self.repositories
                .iter()
                .filter(|r| r.matches(q))
                .take(8)
                .map(|r| Reference::Git {
                    repository: r.endpoint.clone(),
                    branch: r.branch.clone(),
                    commit: String::new(),
                }),
        );
        results.sort_by_key(|r| {
            let label = r.display_label().to_lowercase();
            if label == q {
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

    fn context_action(&mut self, action: ContextAction, cx: &mut Context<Self>) {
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
            .filter_map(|m| self.references.get(&m.key))
            .collect();
        live.push(&reference);
        if let Err(error) = freeze(&live) {
            self.error = Some(error);
            cx.notify();
            return false;
        }
        let Some((range, _)) = self.editor.read(cx).mention_query() else {
            self.error = Some("Type @ in the prompt to choose where to add this context.".into());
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
        div().px(px(theme::READING_INSET)).flex().flex_col().gap_2()
            .child("Use an existing directory on the selected machine (no copied inputs or managed outputs)")
            .child(crate::forms::field("Directory", crate::forms::input(&self.directory.path, 32.)))
            .children(self.directory.error.as_ref().map(|error| div().text_sm().text_color(theme::danger()).child(error.clone())))
            .child(div().flex().gap_2()
                .child(button("add-directory", "Use directory").on_click(cx.listener(|this, _, _, cx| this.add_directory(cx))))
                .child(button("cancel-directory", "Cancel").on_click(cx.listener(|this, _, _, cx| this.close_directory(cx)))))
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
            self.focus = Focus::GitField(*field);
            cx.notify();
            return;
        }
        if self.editor.read(cx).mention_query().is_none() {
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

    fn git_form(&self, cx: &mut Context<Self>) -> ev_gui::Div {
        use crate::forms::{field, input};
        div()
            .tab_group()
            .capture_key_down(
                cx.listener(|this, event: &ev_gui::KeyDownEvent, window, cx| {
                    if event.keystroke.key == "tab"
                        && !event.keystroke.modifiers.shift
                        && !event.keystroke.modifiers.platform
                        && !event.keystroke.modifiers.control
                        && !event.keystroke.modifiers.alt
                        && this.repository_focused(window, cx)
                        && this.accept_repository(cx)
                    {
                        cx.stop_propagation();
                    } else {
                        ev_view_ui::controls::plain_tab_navigation(event, window, cx);
                    }
                }),
            )
            .capture_action(
                cx.listener(|this, _: &crate::editor::Complete, window, cx| {
                    if !this.repository_focused(window, cx) || !this.accept_repository(cx) {
                        window.focus_next();
                    }
                    cx.stop_propagation();
                }),
            )
            .px(px(theme::READING_INSET))
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .text_sm()
                    .child("Copy a Git repository when this session starts"),
            )
            .child(field("Repository", input(&self.git.repository, 32.)))
            .when(self.git.suggestions, |d| {
                d.child(self.repository_picker(cx))
            })
            .children(self.git_error(0))
            .child(field("Branch", input(&self.git.branch, 32.)))
            .children(self.git_error(1))
            .child(field("Commit (optional)", input(&self.git.commit, 32.)))
            .children(self.git_error(2))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        button("add-git-copy", "Add copy")
                            .tab_index(0)
                            .focus(|button| button.border_color(theme::accent()))
                            .on_click(cx.listener(|this, _, _, cx| this.add_git(cx))),
                    )
                    .child(
                        button("cancel-git-copy", "Cancel")
                            .tab_index(0)
                            .focus(|button| button.border_color(theme::accent()))
                            .on_click(cx.listener(|this, _, _, cx| this.close_git(cx))),
                    ),
            )
    }

    fn context_picker(&self, cx: &mut Context<Self>) -> ev_gui::Div {
        let mut picker = div().flex().flex_col().gap_1();
        if !self.picking(cx) {
            return picker;
        }
        let results = self.results(cx);
        let count = results.len();
        let mut group = "";
        for (index, reference) in results.into_iter().enumerate() {
            if reference.kind() != group {
                group = reference.kind();
                picker = picker.child(div().text_xs().text_color(theme::muted()).child(group));
            }
            picker = picker.child(
                div()
                    .id(("mention", index))
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .when(index == self.highlighted, |d| d.bg(theme::selected()))
                    .hover(|d| d.bg(theme::hover()))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(reference.display_label())
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme::muted())
                                    .truncate()
                                    .child(reference.detail().to_owned()),
                            ),
                    )
                    .on_mouse_down(
                        ev_gui::MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.select_reference(reference.clone(), cx);
                        }),
                    ),
            );
        }
        for (offset, action) in self.actions(cx).into_iter().enumerate() {
            picker = picker.child(
                button(("context-action", offset), action.label())
                    .when(self.highlighted == count + offset, |d| {
                        d.bg(theme::selected())
                    })
                    .on_click(cx.listener(move |this, _, _, cx| this.context_action(action, cx))),
            );
        }
        if self.loading {
            picker = picker.child("Loading context...");
        } else if self.choice_count(cx) == 0 {
            picker = picker.child(
                div()
                    .p_2()
                    .text_sm()
                    .text_color(theme::muted())
                    .child("No matching context. Try a project name, git, or directory."),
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

    fn prompt_surface(
        &self,
        picker: ev_gui::Div,
        cx: &mut Context<Self>,
    ) -> ev_gui::Stateful<ev_gui::Div> {
        div()
            .id("new-session-prompt")
            .relative()
            .w_full()
            .min_w_0()
            .child(self.session.clone())
            .when(self.picking(cx), |surface| {
                surface.child(ev_gui::deferred(
                    div()
                        .id("context-picker")
                        .absolute()
                        .occlude()
                        .left_0()
                        .top(ev_gui::relative(1.))
                        .w_full()
                        .max_h(px(240.))
                        .overflow_y_scroll()
                        .p_2()
                        .rounded_lg()
                        .border_1()
                        .border_color(theme::border())
                        .bg(theme::raised())
                        .shadow_md()
                        .child(picker),
                ))
            })
    }
}

impl Render for NewSession {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        match self.focus {
            Focus::Prompt => self.session.read(cx).focus_box(window, cx),
            Focus::Send => self.send.focus(window),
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
        let picker = self.context_picker(cx);
        let machines = self.machine_controls(cx);
        let prompt = self.prompt_surface(picker, cx);
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .bg(theme::ground())
            .text_color(theme::text())
            .child(
                div()
                    .w_full()
                    .max_w(px(theme::READING_MEASURE + 2. * theme::READING_INSET))
                    .py_8()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(
                        div()
                            .px(px(theme::READING_INSET))
                            .text_2xl()
                            .child("What would you like to do?"),
                    )
                    .child(prompt)
                    .when(self.directory.open, |d| d.child(self.directory_form(cx)))
                    .when(self.git.open, |d| d.child(self.git_form(cx)))
                    .children(self.error.as_ref().map(|error| {
                        div()
                            .px(px(theme::READING_INSET))
                            .text_sm()
                            .text_color(theme::danger())
                            .child(error.clone())
                    }))
                    .when(self.places.len() > 1, |d| {
                        d.child(div().px(px(theme::READING_INSET)).child(machines))
                    })
                    .when(self.places.len() == 1, |d| {
                        d.child(
                            div()
                                .px(px(theme::READING_INSET))
                                .text_xs()
                                .text_color(theme::faint())
                                .child(format!(
                                    "Runs on {} · @ adds a project, directory, or working copies",
                                    self.places[0].machine
                                )),
                        )
                    }),
            )
    }
}

fn button(
    id: impl Into<ev_gui::ElementId>,
    label: impl Into<ev_gui::SharedString>,
) -> ev_gui::Stateful<ev_gui::Div> {
    crate::cards::button(id, false).child(label.into())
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
            assert!(draft.error.as_deref().unwrap().contains("Type @"));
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
            assert!(draft.read(cx).send.is_focused(window));
        });
    }

    #[ev_gui::test]
    fn git_form_tab_moves_between_fields(cx: &mut ev_gui::TestAppContext) {
        let (draft, cx) = cx.add_window_view(|_, cx| NewSession::new(Vec::new(), cx));
        cx.update(|_, cx| cx.bind_keys(crate::editor::bindings()));
        draft.update(cx, |draft, cx| {
            draft.git.open = true;
            draft.focus = Focus::Git;
            cx.notify();
        });
        cx.update(|window, cx| {
            window.draw(cx).clear();
            window.draw(cx).clear();
        });
        for (key, index) in [("tab", 1), ("tab", 2), ("shift-tab", 1), ("shift-tab", 0)] {
            cx.simulate_keystrokes(key);
            cx.update(|window, cx| {
                window.draw(cx).clear();
                assert!(
                    draft.read(cx).git.editors()[index]
                        .read(cx)
                        .focus_handle(cx)
                        .is_focused(window)
                );
            });
        }
        // both actions participate in traversal, and Cancel works without a mouse.
        for _ in 0..4 {
            cx.simulate_keystrokes("tab");
            cx.update(|window, cx| window.draw(cx).clear());
        }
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
                    assert!(draft.read(cx).send.is_focused(window));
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
            let before = draft.selection_key(cx);
            draft.set_catalog(
                vec![project("Other"), research],
                vec![recent_repository()],
                cx,
            );
            assert_eq!(draft.selection_key(cx), before);
            draft.set_catalog(vec![project("Other")], vec![], cx);
            assert!(draft.selection_key(cx).is_none());
            draft.choose(cx);
            assert_eq!(draft.editor.read(cx).mentions(), []);
        });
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
