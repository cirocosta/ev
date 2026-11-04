//! Cmd-K and Cmd-P share field-aware search, explicit scopes and a virtual list.
//! Listings refresh in place; activation is tied to the palette's session context.

mod search;
#[cfg(test)]
mod tests;
mod view;
#[cfg(all(test, feature = "perf"))]
mod workload_perf;

use ev_gui::{
    AnyElement, App, Context, Entity, EventEmitter, Focusable as _, FontWeight, IntoElement,
    ParentElement, Render, SharedString, Styled, Window, div, prelude::*, px,
};

use super::{Key, Root, workbench::Surface};
use crate::editor::{Editor, EditorEvent};
use crate::theme;
use search::{Query, Rank};

const SHOWN: usize = 10;
const ROW_HEIGHT: f32 = 36.;

#[derive(Clone)]
pub(super) enum Target {
    Session(Key),
    /// Slash commands only prefill the composer; they never run on selection.
    Command(&'static str),
    File(String),
    Action(std::rc::Rc<dyn ev_gui::Action>),
    Machine(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Identity {
    Session(Key),
    Command(&'static str),
    File(String),
    Action(&'static str),
    Machine(String),
}

#[derive(Clone)]
pub(super) struct Item {
    kind: &'static str,
    label: SharedString,
    detail: SharedString,
    context: SharedString,
    name_key: String,
    key: String,
    target: Target,
    /// Current and archived sessions stay searchable but are not suggestions.
    hide_default: bool,
}

impl Item {
    fn new(kind: &'static str, label: String, detail: String, target: Target) -> Self {
        let detail: SharedString = detail.into();
        Self {
            kind,
            name_key: search::fold(&label),
            key: search::fold(&detail),
            label: label.into(),
            context: detail.clone(),
            detail,
            target,
            hide_default: false,
        }
    }

    fn identity(&self) -> Identity {
        match &self.target {
            Target::Session(key) => Identity::Session(key.clone()),
            Target::Command(name) => Identity::Command(name),
            Target::File(path) => Identity::File(path.clone()),
            Target::Action(action) => Identity::Action(action.name()),
            Target::Machine(name) => Identity::Machine(name.clone()),
        }
    }

    fn matches_identity(&self, identity: &Identity) -> bool {
        match (&self.target, identity) {
            (Target::Session(a), Identity::Session(b)) => a == b,
            (Target::Command(a), Identity::Command(b)) => a == b,
            (Target::File(a), Identity::File(b)) | (Target::Machine(a), Identity::Machine(b)) => {
                a == b
            }
            (Target::Action(a), Identity::Action(b)) => a.name() == *b,
            _ => false,
        }
    }

    fn scope(&self) -> Scope {
        match self.target {
            Target::Session(_) => Scope::Sessions,
            Target::Command(_) => Scope::Commands,
            Target::File(_) => Scope::Files,
            Target::Action(_) => Scope::Actions,
            Target::Machine(_) => Scope::Machines,
        }
    }

    fn suggestion_priority(&self) -> usize {
        match &self.target {
            Target::Action(action) => {
                let common = [
                    ev_gui::Action::name(&super::OpenFilePicker),
                    ev_gui::Action::name(&crate::session::ToggleChanges),
                    ev_gui::Action::name(&super::NextNeedingYou),
                    ev_gui::Action::name(&crate::settings::OpenSettings),
                ];
                if action.name() == ev_gui::Action::name(&crate::Quit) {
                    return usize::MAX;
                }
                common
                    .iter()
                    .position(|name| *name == action.name())
                    .unwrap_or(common.len())
            }
            Target::Command(name) => ["/changes", "/files", "/help"]
                .iter()
                .position(|common| common == name)
                .unwrap_or(3),
            _ => 0,
        }
    }

    fn hint(&self) -> &'static str {
        match self.target {
            Target::Command(_) => "Enter to write command into message box",
            Target::Action(_) => "Enter to run action",
            _ => "Enter to open",
        }
    }
}

pub(super) enum State {
    Closed,
    Wanted(Mode),
    Open(Entity<Palette>, #[allow(dead_code)] ev_gui::Subscription),
}

impl State {
    pub(super) fn is_open(&self) -> bool {
        !matches!(self, State::Closed)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Everything,
    Files,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scope {
    All,
    Sessions,
    Commands,
    Actions,
    Machines,
    Files,
}

impl Scope {
    const ALL: [Self; 6] = [
        Self::All,
        Self::Sessions,
        Self::Commands,
        Self::Actions,
        Self::Machines,
        Self::Files,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Sessions => "Sessions",
            Self::Commands => "Commands",
            Self::Actions => "Actions",
            Self::Machines => "Machines",
            Self::Files => "Files",
        }
    }
}

/// Only recognized leading prefixes are syntax; paths and unknown prefixes stay text.
fn scoped_query(text: &str) -> (Option<Scope>, &str) {
    let text = text.trim_start();
    if let Some((prefix, query)) = text.split_once(':') {
        let scope = match prefix.to_ascii_lowercase().as_str() {
            "session" => Some(Scope::Sessions),
            "command" => Some(Scope::Commands),
            "action" => Some(Scope::Actions),
            "machine" => Some(Scope::Machines),
            "file" => Some(Scope::Files),
            _ => None,
        };
        if scope.is_some() {
            return (scope, query.trim_start());
        }
    }
    (None, text)
}

pub(super) enum PaletteEvent {
    Run(Target),
    LoadFiles,
    Close,
}

#[derive(Debug, PartialEq, Eq)]
enum Files {
    NotRequested,
    Loading,
    Ready,
    Failed(String),
    Unavailable,
}

pub(super) struct Palette {
    items: Vec<Item>,
    /// All ranked indices, not just the visible ten.
    shown: Vec<usize>,
    scored: Vec<(Rank, usize)>,
    defaults: [Vec<usize>; 4],
    selected: Option<usize>,
    /// A removed target disarms Enter until explicit navigation or editing.
    disarmed: bool,
    scope: Scope,
    effective_scope: Scope,
    parsed: Query,
    /// Editor notifications include caret changes, not only query edits.
    text: String,
    query: Entity<Editor>,
    context: Option<Key>,
    files: Files,
    scroll: ev_gui::UniformListScrollHandle,
    _subscriptions: [ev_gui::Subscription; 2],
}

impl EventEmitter<PaletteEvent> for Palette {}

impl Palette {
    pub(super) fn new(
        mut items: Vec<Item>,
        mode: Mode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let scope = if mode == Mode::Files {
            Scope::Files
        } else {
            Scope::All
        };
        let query = cx.new(|cx| {
            let mut editor =
                Editor::new("Search names and context; action: or file: to narrow", cx)
                    .single_line();
            editor.set_suggesting(true);
            editor
        });
        window.focus(&query.focus_handle(cx));
        let keys = cx.subscribe(&query, |this: &mut Self, _, event, cx| match event {
            EditorEvent::Send | EditorEvent::Queue | EditorEvent::Complete => this.run(cx),
            EditorEvent::Interrupt => cx.emit(PaletteEvent::Close),
            EditorEvent::Move(delta) => this.move_by(*delta, cx),
            EditorEvent::Pasted | EditorEvent::EditDraft => {}
        });
        let typed = cx.observe(&query, |this: &mut Self, query, cx| {
            let text = query.read(cx).text();
            if text != this.text {
                let text = text.to_string();
                this.filter(&text);
                this.request_files(cx);
                cx.notify();
            }
        });
        // stable file indices let listing refreshes leave file results untouched.
        items.sort_by_key(|item| item.scope() != Scope::Files);
        let mut palette = Self {
            items,
            shown: Vec::new(),
            scored: Vec::new(),
            defaults: std::array::from_fn(|_| Vec::new()),
            selected: None,
            disarmed: false,
            scope,
            effective_scope: scope,
            parsed: Query::new(""),
            text: String::new(),
            query,
            context: None,
            files: Files::NotRequested,
            scroll: ev_gui::UniformListScrollHandle::new(),
            _subscriptions: [keys, typed],
        };
        palette.filter("");
        palette
    }

    fn request_files(&mut self, cx: &mut Context<Self>) {
        if self.effective_scope == Scope::Files && self.files == Files::NotRequested {
            if self.context.is_some() {
                self.files = Files::Loading;
                cx.emit(PaletteEvent::LoadFiles);
            } else {
                self.files = Files::Unavailable;
            }
        }
    }

    fn selected_identity(&self) -> Option<Identity> {
        self.selected
            .and_then(|at| self.shown.get(at))
            .map(|&i| self.items[i].identity())
    }

    /// Candidate updates never silently substitute another Enter target.
    fn replace_items(&mut self, items: Vec<Item>, files: bool, cx: &mut Context<Self>) {
        debug_assert!(
            items
                .iter()
                .all(|item| (item.scope() == Scope::Files) == files)
        );
        let file_count = self
            .items
            .partition_point(|item| item.scope() == Scope::Files);
        if !files && self.effective_scope == Scope::Files {
            self.items.truncate(file_count);
            self.items.extend(items);
            cx.notify();
            return;
        }
        let selected = self.selected_identity();
        if files {
            self.items.splice(..file_count, items);
        } else {
            self.items.truncate(file_count);
            self.items.extend(items);
        }
        let text = self.text.clone();
        self.rank(&text, false);
        self.selected = if let Some(identity) = selected {
            let found = self
                .shown
                .iter()
                .position(|&i| self.items[i].matches_identity(&identity));
            self.disarmed |= found.is_none();
            found
        } else if self.disarmed {
            None
        } else {
            (!self.shown.is_empty()).then_some(0)
        };
        cx.notify();
    }

    pub(super) fn set_files(&mut self, files: Result<Vec<Item>, String>, cx: &mut Context<Self>) {
        match files {
            Ok(items) => {
                self.files = Files::Ready;
                self.replace_items(items, true, cx);
            }
            Err(error) => self.files = Files::Failed(error),
        }
        cx.notify();
    }

    fn filter(&mut self, query: &str) {
        query.clone_into(&mut self.text);
        self.rank(query, true);
        self.disarmed = false;
        self.selected = (!self.shown.is_empty()).then_some(0);
        self.reveal();
    }

    fn rank(&mut self, text: &str, restrict: bool) {
        let (scope, query) = scoped_query(text);
        let effective_scope = scope.unwrap_or(self.scope);
        let parsed = Query::new(query);
        // with unchanged candidates/scope, a strict normalized suffix only
        // strengthens the last token or adds requirements. Empty suggestions
        // exclude targets that nonempty queries must search again.
        let narrow = restrict
            && effective_scope == self.effective_scope
            && !self.parsed.text.is_empty()
            && parsed.text.len() > self.parsed.text.len()
            && parsed.text.starts_with(&self.parsed.text);
        self.effective_scope = effective_scope;
        self.parsed = parsed;
        let empty = self.parsed.text.is_empty();
        let candidates = self.items.iter().enumerate().filter(|(_, item)| {
            let scope = item.scope();
            let included = if self.effective_scope == Scope::All {
                scope != Scope::Files
            } else {
                scope == self.effective_scope
            };
            included && !(empty && item.hide_default)
        });
        if empty {
            self.shown.clear();
            self.shown.extend(candidates.map(|(i, _)| i));
            if self.effective_scope == Scope::All {
                self.balance_defaults();
            }
        } else {
            self.scored.clear();
            if narrow {
                self.scored.extend(self.shown.iter().filter_map(|&i| {
                    let item = &self.items[i];
                    search::rank(&item.name_key, &item.key, &self.parsed).map(|rank| (rank, i))
                }));
            } else {
                self.scored.extend(candidates.filter_map(|(i, item)| {
                    search::rank(&item.name_key, &item.key, &self.parsed).map(|rank| (rank, i))
                }));
            }
            self.scored.sort_unstable();
            self.shown.clear();
            self.shown.extend(self.scored.iter().map(|&(_, i)| i));
        }
    }

    fn balance_defaults(&mut self) {
        let buckets = &mut self.defaults;
        for bucket in buckets.iter_mut() {
            bucket.clear();
        }
        for &i in &self.shown {
            let bucket = match self.items[i].scope() {
                Scope::Sessions => 0,
                Scope::Actions => 1,
                Scope::Commands => 2,
                Scope::Machines => 3,
                _ => continue,
            };
            buckets[bucket].push(i);
        }
        for bucket in &mut buckets[1..3] {
            bucket.sort_by_key(|&i| self.items[i].suggestion_priority());
        }
        self.shown.clear();
        let mut offset = 0;
        loop {
            let before = self.shown.len();
            for bucket in buckets.iter() {
                if let Some(&i) = bucket.get(offset) {
                    self.shown.push(i);
                }
            }
            if before == self.shown.len() {
                break;
            }
            offset += 1;
        }
    }

    fn reveal(&self) {
        if let Some(selected) = self.selected {
            self.scroll
                .scroll_to_item(selected, ev_gui::ScrollStrategy::Center);
        } else {
            self.scroll.scroll_to_item(0, ev_gui::ScrollStrategy::Top);
        }
    }

    fn move_by(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.shown.is_empty() {
            return;
        }
        let n = self.shown.len().cast_signed();
        let at = self
            .selected
            .map_or(if delta < 0 { 0 } else { -1 }, usize::cast_signed);
        self.selected = Some((at + delta).rem_euclid(n).cast_unsigned());
        self.disarmed = false;
        self.reveal();
        cx.notify();
    }

    fn run(&mut self, cx: &mut Context<Self>) {
        if let Some(i) = self.selected.and_then(|at| self.shown.get(at)) {
            cx.emit(PaletteEvent::Run(self.items[*i].target.clone()));
        }
    }

    fn pick(&mut self, identity: &Identity, cx: &mut Context<Self>) {
        if let Some(row) = self
            .shown
            .iter()
            .position(|&i| self.items[i].matches_identity(identity))
        {
            self.selected = Some(row);
            self.disarmed = false;
            self.run(cx);
        }
    }

    fn choose_scope(&mut self, scope: Scope, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.query.read(cx).text().to_string();
        let (_, query) = scoped_query(&text);
        self.scope = scope;
        self.query
            .update(cx, |editor, cx| editor.set_text(query, cx));
        self.filter(query);
        self.request_files(cx);
        window.focus(&self.query.focus_handle(cx));
        cx.notify();
    }

    fn note(&self) -> &str {
        if self.disarmed {
            return "Selected result is no longer available. Use arrows to select another.";
        }
        if self.effective_scope == Scope::Files {
            match &self.files {
                Files::Loading | Files::NotRequested => return "Loading workspace files...",
                Files::Failed(error) => return error,
                Files::Unavailable => return "Open a session to search its workspace files.",
                Files::Ready => {}
            }
        }
        "No matches. Try a shorter query or another scope."
    }
}

impl Root {
    fn palette_context(&self) -> Option<Key> {
        self.session.as_ref().and(self.selected.clone())
    }

    pub(super) fn palette_items(&self, cx: &App) -> Vec<Item> {
        let mut items = Vec::new();
        if let Ok(machines) = &self.machines {
            let entries = super::listing::entries(machines);
            let recent: std::collections::HashMap<_, _> = self
                .tab_used
                .iter()
                .rev()
                .enumerate()
                .map(|(i, key)| (key, i))
                .collect();
            let mut sessions = Vec::with_capacity(entries.len());
            let mut project_labels = std::collections::HashMap::new();
            for (position, (machine, s)) in entries.into_iter().enumerate() {
                let title = s.display_title();
                let title = if title.trim().is_empty() {
                    crate::session::short(&s.id).to_string()
                } else {
                    title.to_string()
                };
                // keyed by the borrowed id: a formatted key per session
                // allocated more than the label lookups it saves.
                let project = project_labels
                    .entry(s.project_id.as_deref().filter(|id| !id.is_empty()))
                    .or_insert_with(|| self.project_label(&super::listing::project_key(s)));
                let mut detail = String::with_capacity(project.len() + machine.len() + 4);
                detail.push_str(project);
                detail.push_str(" · ");
                detail.push_str(machine);
                let key = (machine.to_string(), s.id.clone());
                let worker = s.parent.is_some();
                let mut context = String::with_capacity(
                    detail.len() + s.status.len() + s.cwd.len() + s.id.len() + 16,
                );
                context.push_str(&detail);
                context.push_str(" · ");
                context.push_str(&s.status);
                if worker {
                    context.push_str(" · worker");
                }
                for part in [&s.cwd, &s.id] {
                    context.push('\n');
                    context.push_str(part);
                }
                let context: SharedString = context.into();
                let hide_default =
                    self.selected.as_ref() == Some(&key) || super::listing::archived(s);
                let order = (
                    recent.get(&key).copied().unwrap_or(usize::MAX),
                    worker,
                    position,
                );
                let item = Item {
                    kind: "Session",
                    name_key: search::fold(&title),
                    key: search::fold(&context),
                    label: title.into(),
                    detail: detail.into(),
                    context,
                    target: Target::Session(key),
                    hide_default,
                };
                sessions.push((order, item));
            }
            sessions.sort_by_key(|(order, _)| *order);
            items.extend(sessions.into_iter().map(|(_, item)| item));
        }
        if self.session.is_some() {
            for (name, detail) in crate::commands::catalog() {
                items.push(Item::new(
                    "Command",
                    name.to_string(),
                    detail.to_string(),
                    Target::Command(name),
                ));
            }
        }
        for (name, key, action) in crate::shortcuts::actions(cx) {
            items.push(Item::new(
                "Action",
                name.to_string(),
                key,
                Target::Action(action.into()),
            ));
        }
        if let Ok(machines) = &self.machines {
            for m in machines {
                let state = if m.stale.is_some() || m.sessions.is_err() {
                    "unavailable"
                } else {
                    "machine page"
                };
                items.push(Item::new(
                    "Machine",
                    m.server.machine.clone(),
                    state.into(),
                    Target::Machine(m.server.machine.clone()),
                ));
            }
        }
        items
    }

    pub(super) fn toggle_palette(&mut self, cx: &mut Context<Self>) {
        self.toggle_mode(Mode::Everything, cx);
    }

    pub(super) fn toggle_file_picker(&mut self, cx: &mut Context<Self>) {
        if self.session.is_some() || self.palette.is_open() {
            self.toggle_mode(Mode::Files, cx);
        }
    }

    fn toggle_mode(&mut self, mode: Mode, cx: &mut Context<Self>) {
        if let State::Open(palette, _) = &self.palette {
            let wanted = if mode == Mode::Files {
                Scope::Files
            } else {
                Scope::All
            };
            if palette.read(cx).effective_scope != wanted {
                let palette = palette.clone();
                palette.update(cx, |palette, cx| {
                    palette.scope = wanted;
                    palette.query.update(cx, |query, cx| query.set_text("", cx));
                    palette.filter("");
                    palette.request_files(cx);
                    cx.notify();
                });
                return;
            }
        }
        if self.palette.is_open() {
            self.palette = State::Closed;
            self.focus_composer(cx);
        } else {
            self.palette = State::Wanted(mode);
            cx.notify();
        }
    }

    fn active_palette(&self, palette: &Entity<Palette>, cx: &App) -> bool {
        matches!(&self.palette, State::Open(active, _) if active == palette)
            && palette.read(cx).context == self.palette_context()
    }

    fn load_files(&self, palette: &Entity<Palette>, cx: &mut Context<Self>) {
        let Some((client, session)) = self
            .session
            .as_ref()
            .map(|view| view.read(cx))
            .map(|view| (view.client(), view.id.clone()))
        else {
            return;
        };
        let palette = palette.downgrade();
        cx.spawn(async move |root, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { client.all_files(&session) })
                .await;
            let _ = root.update(cx, |root, cx| {
                if let Some(palette) = palette
                    .upgrade()
                    .filter(|palette| root.active_palette(palette, cx))
                {
                    let items = result
                        .map_err(|e| e.to_string())
                        .map(|listed| listed.files.into_iter().map(file_item).collect());
                    palette.update(cx, |palette, cx| palette.set_files(items, cx));
                }
            });
        })
        .detach();
    }

    /// Called only at listing changes, never by rendering or an animation tick.
    pub(super) fn refresh_palette(&self, cx: &mut Context<Self>) {
        if let State::Open(palette, _) = &self.palette {
            let items = self.palette_items(cx);
            palette.update(cx, |palette, cx| palette.replace_items(items, false, cx));
        }
    }

    pub(super) fn open_wanted_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let State::Open(palette, _) = &self.palette
            && palette.read(cx).context != self.palette_context()
        {
            self.palette = State::Closed;
            self.focus_composer(cx);
        }
        let State::Wanted(mode) = self.palette else {
            return;
        };
        let items = self.palette_items(cx);
        let context = self.palette_context();
        let palette = cx.new(|cx| {
            let mut palette = Palette::new(items, mode, window, cx);
            palette.context = context;
            palette
        });
        let events = cx.subscribe_in(&palette, window, Self::palette_event);
        self.palette = State::Open(palette.clone(), events);
        palette.update(cx, Palette::request_files);
    }

    fn palette_event(
        &mut self,
        palette: &Entity<Palette>,
        event: &PaletteEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.active_palette(palette, cx) {
            return;
        }
        if matches!(event, PaletteEvent::LoadFiles) {
            self.load_files(palette, cx);
            return;
        }
        self.palette = State::Closed;
        match event {
            PaletteEvent::Close => self.focus_composer(cx),
            PaletteEvent::Run(Target::Session(key)) => {
                if let Some(client) = self.client_for(&key.0) {
                    self.navigate_session(key.0.clone(), key.1.clone(), &client, cx);
                    self.focus_composer(cx);
                }
            }
            PaletteEvent::Run(Target::Command(name)) => {
                if let Some(key) = self.palette_context() {
                    // a file's owner may have no mounted conversation to receive the command.
                    self.select_tab(&key, cx);
                    if self.workbench.focused.as_ref().and_then(Surface::session) == Some(&key)
                        && let Some(session) = &self.session
                    {
                        session.update(cx, |view, cx| view.prefill(&format!("{name} "), cx));
                    }
                }
                self.focus_composer(cx);
            }
            PaletteEvent::Run(Target::Machine(name)) => self.show_machine(name, cx),
            PaletteEvent::Run(Target::File(path)) => {
                if let Some(session) = &self.session {
                    session.update(cx, |view, cx| view.open_workspace_file(path, cx));
                }
            }
            PaletteEvent::Run(Target::Action(action)) => {
                self.focus_composer(cx);
                window.dispatch_action(action.boxed_clone(), cx);
            }
            PaletteEvent::LoadFiles => unreachable!(),
        }
        cx.notify();
    }

    pub(super) fn palette_overlay(&self) -> Option<AnyElement> {
        let State::Open(palette, _) = &self.palette else {
            return None;
        };
        Some(
            ev_gui::deferred(div().absolute().inset_0().child(palette.clone()))
                .with_priority(5)
                .into_any_element(),
        )
    }
}

fn file_item(path: String) -> Item {
    let (dir, name) = path.rsplit_once('/').unwrap_or(("", &path));
    Item {
        kind: "File",
        label: name.to_string().into(),
        detail: dir.to_string().into(),
        context: path.clone().into(),
        name_key: search::fold(name),
        key: search::fold(&path),
        target: Target::File(path),
        hide_default: false,
    }
}

#[cfg(feature = "perf")]
impl Root {
    /// Types into the palette through the editor, as a key press does.
    pub(super) fn type_palette(&self, key: &str, window: &mut Window, cx: &mut App) {
        use ev_gui::EntityInputHandler as _;
        if let State::Open(palette, _) = &self.palette {
            let query = palette.read(cx).query.clone();
            query.update(cx, |editor, cx| {
                if key.is_empty() {
                    editor.set_text("", cx);
                } else {
                    editor.replace_text_in_range(None, key, window, cx);
                }
            });
        }
    }
}
