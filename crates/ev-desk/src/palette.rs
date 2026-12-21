//! The command palette (`docs/desk.md`, "Palette"): Cmd-K
//! searches sessions, commands, actions and machines in one list, and
//! Cmd-P the files of the open session's workspace. This module is the
//! model, ported from the old viewer's `root/palette.rs`: the scopes, the
//! items, the ranking, the selection and what Enter means. `view` draws
//! it as a modal layer and `palette_ops` carries out what it chose.
//!
//! The palette keeps its items per session, from the directory's change
//! list: a generation builds the items of the sessions that changed and
//! shares the rest by `Arc`. A scope that does not search the sessions
//! builds none. Matching and ordering run on a worker (`rank`), and the
//! rows on screen stay until the list for the new query is in. The
//! selected target survives a refresh; a target that a refresh removed
//! disarms Enter until the reader selects another row.

mod rank;
pub mod search;
mod view;

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use ev_host::Waker;
use ev_live::{Change, DirectorySnap, MachineSnap, SessionKey, SessionStatus, Summary, Tree};
use ev_ui::{Id, TextFieldState};
use rustc_hash::FxHashMap;

use crate::keys::Action;
pub(crate) use view::declare_with_directory;
pub use view::{Out, declare};

use rank::{Corpus, Job, Ranked, Ranker};
use search::{Query, Rank};

/// The rows shown at once.
pub const SHOWN: usize = 10;
/// A row's height.
pub const ROW_HEIGHT: f32 = crate::chrome::popup::Popup::PALETTE.row;

/// What Enter does with a row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// Opens the session.
    Session(SessionKey),
    /// Slash commands only prefill the message box; they never run on
    /// selection.
    Command(&'static str),
    /// Opens the file of the workspace.
    File(String),
    /// Runs the action.
    Action(Action),
    /// Opens the machine's page.
    Machine(String),
}

impl Target {
    /// A number that stays with the target while a refresh reorders the
    /// rows, so a press that began on a row ends on it or on nothing.
    pub fn id(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = rustc_hash::FxHasher::default();
        match self {
            Self::Session(key) => (0u8, &*key.machine, &*key.id).hash(&mut hasher),
            Self::Command(name) => (1u8, name).hash(&mut hasher),
            Self::File(path) => (2u8, path).hash(&mut hasher),
            Self::Action(action) => (3u8, action).hash(&mut hasher),
            Self::Machine(name) => (4u8, name).hash(&mut hasher),
        }
        hasher.finish()
    }
}

#[cfg(feature = "probe")]
thread_local! {
    static BUILT: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// How many items the calling thread has built (formatted and folded)
/// since it started. The window's thread is the UI thread: a test or a
/// perf case reads it before and after a frame to count the items the
/// frame paid for, which does not depend on the machine's load.
#[cfg(feature = "probe")]
pub fn built_here() -> u64 {
    BUILT.with(std::cell::Cell::get)
}

#[cfg(feature = "probe")]
fn built() {
    BUILT.with(|count| count.set(count.get() + 1));
}

/// How a session's status reads in its context line.
fn status_word(status: SessionStatus) -> &'static str {
    match status {
        SessionStatus::Idle => "idle",
        SessionStatus::Running => "running",
        SessionStatus::Approval => "approval",
        SessionStatus::Question => "question",
        SessionStatus::Closed => "closed",
    }
}

/// A session's id cut to the length the old viewer shows.
fn short(id: &str) -> &str {
    id.char_indices().nth(12).map_or(id, |(at, _)| &id[..at])
}

/// A row of the list.
#[derive(Clone, Debug)]
pub struct Item {
    /// "Session", "Command", "Action", "Machine" or "File".
    pub kind: &'static str,
    /// The name the query matches first.
    pub label: String,
    /// The second column: the project and machine, a key, a directory.
    pub detail: String,
    /// What the details panel and the second match field show.
    pub context: String,
    fields: search::Fields,
    /// What Enter does.
    pub target: Target,
    /// Archived sessions stay searchable but are not suggestions (the
    /// open session is not one either: the search knows which that is).
    pub hide_default: bool,
    /// A session that a parent started.
    pub worker: bool,
    /// Tab recency at palette open, shared by every query.
    recent: Option<usize>,
}

impl Item {
    /// An action: its detail and context are its key, never marked.
    pub fn is_action(&self) -> bool {
        matches!(self.target, Target::Action(_))
    }

    /// Whether `other` draws the same row: what a row and the details
    /// show, and what Enter does.
    fn draws_as(&self, other: &Item) -> bool {
        self.kind == other.kind
            && self.label == other.label
            && self.detail == other.detail
            && self.context == other.context
            && self.worker == other.worker
            && self.target == other.target
    }

    /// Matches `metadata` in place of the context: an action's key is
    /// shown in symbols and searched in words.
    pub(crate) fn searched_as(mut self, metadata: &str) -> Self {
        self.fields = search::Fields::new(&self.label, metadata);
        self
    }

    /// An item whose match context is its detail.
    pub fn new(kind: &'static str, label: String, detail: String, target: Target) -> Self {
        #[cfg(feature = "probe")]
        built();
        Self {
            kind,
            fields: search::Fields::new(&label, &detail),
            context: detail.clone(),
            label,
            detail,
            target,
            hide_default: false,
            worker: false,
            recent: None,
        }
    }

    /// A session: matched by its title and by its project, machine,
    /// status, directory and ID.
    pub fn session(label: String, detail: String, context: String, key: SessionKey) -> Self {
        #[cfg(feature = "probe")]
        built();
        Self {
            kind: "Session",
            fields: search::Fields::new(&label, &context),
            label,
            detail,
            context,
            target: Target::Session(key),
            hide_default: false,
            worker: false,
            recent: None,
        }
    }

    /// The item of a listed session.
    fn of_summary(summary: &Summary, recent: &FxHashMap<SessionKey, usize>) -> Self {
        let label = if summary.title.trim().is_empty() {
            short(&summary.key.id).to_owned()
        } else {
            summary.title.to_string()
        };
        let project = summary
            .project
            .as_deref()
            .unwrap_or(crate::sidebar::PROJECT);
        // size both strings once, including long worktree paths and IDs
        let detail = [project, " \u{b7} ", &summary.key.machine].concat();
        let worker = summary.parent.is_some();
        let context = [
            detail.as_str(),
            " \u{b7} ",
            status_word(summary.status),
            if worker { " \u{b7} worker" } else { "" },
            "\n",
            &summary.cwd,
            "\n",
            &summary.key.id,
        ]
        .concat();
        let mut item = Self::session(label, detail, context, summary.key.clone());
        item.hide_default = summary.status == SessionStatus::Closed;
        item.worker = worker;
        item.recent = recent.get(&summary.key).copied();
        item
    }

    /// A file of the workspace.
    pub fn file(path: String) -> Self {
        #[cfg(feature = "probe")]
        built();
        let (dir, name) = path.rsplit_once('/').unwrap_or(("", &path));
        Self {
            kind: "File",
            label: name.to_owned(),
            detail: dir.to_owned(),
            context: path.clone(),
            fields: search::Fields::new(name, &path),
            target: Target::File(path),
            hide_default: false,
            worker: false,
            recent: None,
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

    /// The order of the suggestions of an empty query: the common ones
    /// first, Quit last.
    fn suggestion_priority(&self) -> usize {
        match &self.target {
            Target::Action(action) => {
                let common = [
                    Action::Files,
                    Action::ToggleChanges,
                    Action::NextNeeding,
                    Action::Settings,
                ];
                if *action == Action::Quit {
                    return usize::MAX;
                }
                common
                    .iter()
                    .position(|name| name == action)
                    .unwrap_or(common.len())
            }
            Target::Command(name) => ["/changes", "/files", "/help"]
                .iter()
                .position(|common| common == name)
                .unwrap_or(3),
            _ => 0,
        }
    }

    /// What the footer says Enter does.
    pub fn hint(&self) -> &'static str {
        let mac = cfg!(target_os = "macos");
        match self.target {
            Target::Command(_) if mac => "↩ to write command into message box",
            Target::Command(_) => "Enter to write command into message box",
            Target::Action(_) if mac => "↩ to run action",
            Target::Action(_) => "Enter to run action",
            _ if mac => "↩ to open",
            _ => "Enter to open",
        }
    }
}

/// What the list searches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// Every scope but Files.
    All,
    /// Listed sessions.
    Sessions,
    /// Slash commands.
    Commands,
    /// The application's actions.
    Actions,
    /// Machines.
    Machines,
    /// The open session's workspace files.
    Files,
}

impl Scope {
    /// The scopes in the order of the bar and of Ctrl-1 to Ctrl-6.
    pub const ALL: [Self; 6] = [
        Self::All,
        Self::Sessions,
        Self::Commands,
        Self::Actions,
        Self::Machines,
        Self::Files,
    ];

    /// The name on the bar of the scope that is on: with its mark.
    pub fn marked(self) -> &'static str {
        match self {
            Self::All => "\u{2022} All",
            Self::Sessions => "\u{2022} Sessions",
            Self::Commands => "\u{2022} Commands",
            Self::Actions => "\u{2022} Actions",
            Self::Machines => "\u{2022} Machines",
            Self::Files => "\u{2022} Files",
        }
    }

    /// The name on the bar.
    pub fn name(self) -> &'static str {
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

/// Only recognized leading prefixes are syntax; paths and unknown
/// prefixes stay text.
pub fn scoped_query(text: &str) -> (Option<Scope>, &str) {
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

/// Where the files stand.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Files {
    /// Nothing asked yet.
    NotRequested,
    /// The root folder was asked for.
    Loading,
    /// The listing is in.
    Ready,
    /// Some reachable folders could not be fully listed.
    Partial,
    /// The listing failed.
    Failed(String),
    /// No session is open.
    Unavailable,
}

/// Where the keyboard goes back to when the palette closes.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Return {
    /// The message box.
    Composer,
    /// The feed.
    Feed,
    /// The sidebar's list.
    Sidebar,
    /// An ordinary Desk control.
    Control(Id),
    /// Nowhere in particular.
    Nowhere,
}

/// The palette that is open.
// the switches are independent: a list wanted, a key waiting, the focus
#[allow(clippy::struct_excessive_bools)]
pub struct Palette {
    /// The items of each group, as the window knows them now.
    catalog: Catalog,
    /// What is on screen: the newest list the worker finished.
    ranked: Arc<Ranked>,
    ranker: Ranker,
    selected: Option<usize>,
    /// A removed target disarms Enter until explicit navigation or
    /// editing.
    disarmed: bool,
    /// The reader moved or picked a row since the list was asked for: only
    /// then does a refresh keep the selection on its target, and before it
    /// the first row stays selected as the list reorders.
    moved: bool,
    scope: Scope,
    effective_scope: Scope,
    /// The query the list is wanted for.
    wanted: Arc<Query>,
    /// The text the list was last asked for.
    text: String,
    /// A new query or scope waits for its list: the selection starts
    /// over when it arrives, and Enter waits for it.
    fresh: bool,
    /// Enter came while the list was not yet for the query.
    enter_queued: bool,
    /// The count line, for the selection and the count it was made for.
    count: (Option<(Option<usize>, usize)>, String),
    /// The footer's line, for the list and the row it was made for.
    footer: (Option<(usize, usize)>, String),
    /// The query field.
    pub query: TextFieldState,
    /// The session the palette was opened over: the palette closes when
    /// another shows.
    pub context: Option<SessionKey>,
    pub(crate) origin: Option<(crate::panes::PaneId, Option<crate::panes::Resource>)>,
    /// Where the workspace's files stand.
    pub files: Files,
    pub(crate) names_ticket: Option<u64>,
    /// The first row in view.
    top: usize,
    /// Where the keyboard returns to.
    pub back: Return,
    /// The query field takes the keyboard in the next frame.
    pub focus: bool,
}

/// The items the palette searches, and the directory they were built
/// from.
struct Catalog {
    sessions: Tree<Arc<Item>>,
    /// The generation and rows the session items stand for: none until
    /// the first build lands.
    seen: Option<(u64, Tree<Arc<Summary>>)>,
    /// A build of the session items is the worker's.
    building: bool,
    /// A fresh query may see newer rows while the worker builds an
    /// older snapshot. Apply that delta before ranking the query.
    after_build: Option<Arc<DirectorySnap>>,
    others: Arc<[Arc<Item>]>,
    machines: Option<Arc<[MachineSnap]>>,
    files: Arc<[Arc<Item>]>,
    files_building: bool,
    /// The newest corpus, until something changes.
    corpus: Option<Arc<Corpus>>,
    /// Scratch for the directory's change list.
    changes: Vec<Change>,
}

/// The most session items the UI thread builds for one directory
/// generation: a bigger change is the worker's.
const UI_BUILD_MAX: usize = 64;

impl Catalog {
    fn corpus(&mut self) -> Arc<Corpus> {
        let (sessions, others, files) = (&self.sessions, &self.others, &self.files);
        Arc::clone(self.corpus.get_or_insert_with(|| {
            Arc::new(Corpus::new(
                sessions.clone(),
                Arc::clone(others),
                Arc::clone(files),
            ))
        }))
    }
}

/// The sessions, the others and the files, in that order.
type Groups = (Tree<Arc<Item>>, Arc<[Arc<Item>]>, Arc<[Arc<Item>]>);

fn group(items: Vec<Item>, recent: &FxHashMap<SessionKey, usize>) -> Groups {
    let (mut sessions, mut others, mut files) = (Vec::new(), Vec::new(), Vec::new());
    for mut item in items {
        if let Target::Session(key) = &item.target {
            item.recent = recent.get(key).copied();
        }
        let item = Arc::new(item);
        match item.scope() {
            Scope::Sessions => sessions.push(item),
            Scope::Files => files.push(item),
            _ => others.push(item),
        }
    }
    (sessions.into_iter().collect(), others.into(), files.into())
}

impl Palette {
    /// A palette over `items` in `scope`, for a test: nothing wakes the
    /// window when a list is done.
    pub fn new(items: Vec<Item>, scope: Scope) -> Self {
        let waker = Waker::new(Arc::new(AtomicBool::new(false)), Arc::new(|| {}));
        Self::with_waker(waker, items, scope)
    }

    /// A palette over `items` in `scope` whose worker wakes the window
    /// through `waker`.
    pub fn with_waker(waker: Waker, items: Vec<Item>, scope: Scope) -> Self {
        Self::with_recent(waker, items, scope, FxHashMap::default())
    }

    pub(crate) fn with_recent(
        waker: Waker,
        items: Vec<Item>,
        scope: Scope,
        recent: FxHashMap<SessionKey, usize>,
    ) -> Self {
        let (sessions, others, files) = group(items, &recent);
        let mut palette = Self {
            catalog: Catalog {
                sessions,
                seen: None,
                building: false,
                after_build: None,
                others,
                machines: None,
                files,
                files_building: false,
                corpus: None,
                changes: Vec::new(),
            },
            ranked: Arc::new(Ranked::empty()),
            ranker: Ranker::new(waker, recent),
            selected: None,
            disarmed: false,
            moved: false,
            scope,
            effective_scope: scope,
            wanted: Arc::new(Query::new("")),
            text: String::new(),
            fresh: false,
            enter_queued: false,
            count: (None, String::new()),
            footer: (None, String::new()),
            query: TextFieldState::new(),
            context: None,
            origin: None,
            files: Files::NotRequested,
            names_ticket: None,
            top: 0,
            back: Return::Nowhere,
            focus: true,
        };
        palette.filter("");
        palette
    }

    /// The scope the list searches now: the query's prefix, else the
    /// bar's.
    #[allow(clippy::misnamed_getters)]
    pub fn scope(&self) -> Scope {
        self.effective_scope
    }

    /// The parsed query of the list on screen, for highlights.
    pub(crate) fn parsed(&self) -> &Query {
        &self.ranked.query
    }

    /// How many rows the list has.
    pub fn len(&self) -> usize {
        self.ranked.order.len()
    }

    /// Sessions in the corpus behind the displayed rows, including
    /// those filtered out by the query or hidden from suggestions.
    #[cfg(feature = "perf")]
    pub(crate) fn ranked_sessions(&self) -> usize {
        self.ranked.corpus.sessions.len()
    }

    /// Which version of the corpus produced the displayed rows.
    #[cfg(feature = "perf")]
    pub(crate) fn ranked_corpus_id(&self) -> u64 {
        self.ranked.corpus.id
    }

    /// Whether the list is empty.
    pub fn is_empty(&self) -> bool {
        self.ranked.order.is_empty()
    }

    /// The row at `row` of the list.
    pub fn row(&self, row: usize) -> Option<&Item> {
        let at = *self.ranked.order.get(row)?;
        self.ranked.corpus.item(at).map(|item| &**item)
    }

    /// The selected row's place.
    pub fn selected(&self) -> Option<usize> {
        self.selected
    }

    /// The first row in view.
    pub fn top(&self) -> usize {
        self.top
    }

    /// Enter was disarmed by a refresh that removed the selected row.
    pub fn disarmed(&self) -> bool {
        self.disarmed
    }

    /// The text the list is for: what was last asked for, which the
    /// rows show once the worker has answered.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Whether the rows on screen are for the text asked for last.
    pub fn current(&self) -> bool {
        !self.fresh
    }

    /// Items the UI thread built for this palette's thread so far: see
    /// [`built_here`].
    pub fn built_off_thread(&self) -> u64 {
        self.ranker.built()
    }

    /// Candidates the searches of this palette went over so far,
    /// wherever they ran.
    #[cfg(feature = "probe")]
    pub fn visited(&self) -> u64 {
        self.ranker.visited()
    }

    /// Asks for the files when the scope needs them and none were asked:
    /// returns whether the window should ask the data plane.
    pub fn wants_files(&mut self) -> bool {
        if self.effective_scope == Scope::Files && self.files == Files::NotRequested {
            if self.context.is_some() {
                self.files = Files::Loading;
                return true;
            }
            self.files = Files::Unavailable;
        }
        false
    }

    /// The identity of the selected row.
    pub fn selected_target(&self) -> Option<Target> {
        self.selected
            .and_then(|at| self.row(at))
            .map(|item| item.target.clone())
    }

    // a new query starts at the first row. looking for the old
    // selection could scan every result on the UI thread.
    fn target_to_keep(&self) -> Option<Target> {
        if self.fresh {
            None
        } else {
            self.selected_target()
        }
    }

    /// Whether the scope searches the sessions: a scope that does not
    /// builds and refreshes none of their items.
    fn wants_sessions(&self) -> bool {
        matches!(self.effective_scope, Scope::All | Scope::Sessions)
    }

    /// Whether the session items fall behind `generation` of the
    /// directory and the scope has use for them.
    pub(crate) fn sessions_behind(&self, generation: u64) -> bool {
        self.wants_sessions()
            && !self.catalog.building
            && self
                .catalog
                .seen
                .as_ref()
                .is_none_or(|(seen, _)| *seen != generation)
    }

    /// Brings the session items to `snap`: the sessions that changed
    /// since the generation they stand for are built again and the
    /// others stay as they are. The first time, and after a change
    /// too big for this thread, the worker builds them.
    pub(crate) fn sync_sessions(&mut self, snap: &DirectorySnap) {
        if !self.sessions_behind(snap.generation) {
            return;
        }
        let catalog = &mut self.catalog;
        let Some((seen, rows)) = &catalog.seen else {
            // the initial suggestions do not yet include sessions.
            // Enter must wait for the sessions that can outrank them.
            self.fresh = true;
            catalog.building = true;
            self.ranker.build(snap.generation, snap.rows.clone());
            self.take();
            return;
        };
        let mut changes = std::mem::take(&mut catalog.changes);
        snap.changes_since(*seen, rows, &mut changes);
        let touched: usize = changes.iter().map(|c| c.new.len()).sum();
        if touched > UI_BUILD_MAX {
            catalog.building = true;
            catalog.changes = changes;
            self.ranker.build(snap.generation, snap.rows.clone());
            self.take();
            return;
        }
        // from the last region to the first, so the indices of the
        // ones before stay what the list gave
        for change in changes.iter().rev() {
            let items = snap
                .rows
                .range(change.new.clone())
                .map(|summary| self.ranker.session(summary))
                .collect::<Vec<_>>();
            catalog.sessions.splice(change.old.clone(), items);
        }
        changes.clear();
        catalog.changes = changes;
        catalog.seen = Some((snap.generation, snap.rows.clone()));
        catalog.corpus = None;
        self.request();
    }

    // Replace machines and sessions from one snapshot before ranking.
    // An intermediate corpus can cross the inline limit and release Enter
    // before a better session match from the same snapshot is considered.
    fn sync_machines(&mut self, machines: &Arc<[MachineSnap]>) -> bool {
        if self
            .catalog
            .machines
            .as_ref()
            .is_some_and(|known| Arc::ptr_eq(known, machines))
        {
            return false;
        }
        let mut others: Vec<_> = self
            .catalog
            .others
            .iter()
            .filter(|item| item.scope() != Scope::Machines)
            .cloned()
            .collect();
        others.extend(machines.iter().map(|machine| {
            let state = match machine.status {
                ev_live::MachineStatus::Connected => "machine page",
                ev_live::MachineStatus::Lost(_) => "unavailable",
            };
            Arc::new(Item::new(
                "Machine",
                machine.name.to_string(),
                state.to_owned(),
                Target::Machine(machine.name.to_string()),
            ))
        }));
        self.catalog.others = others.into();
        self.catalog.machines = Some(Arc::clone(machines));
        self.catalog.corpus = None;
        self.effective_scope != Scope::Files
    }

    /// The workspace's files came in as paths: the worker makes their
    /// items, replacing the previous catalogue even at the same count.
    pub fn set_file_paths(&mut self, files: Result<Vec<String>, String>) {
        let paths = match files {
            Ok(paths) => {
                self.files = Files::Ready;
                paths
            }
            Err(error) => {
                self.files = Files::Failed(error);
                Vec::new()
            }
        };
        self.catalog.files_building = true;
        self.ranker.files(paths);
        self.take();
    }

    /// Filters for `query` and selects the first row once the list for
    /// it is in: the rows on screen stay until then.
    pub fn filter(&mut self, query: &str) {
        query.clone_into(&mut self.text);
        self.parse_edit();
        self.request();
    }

    // stage all input before ranking. the field, a scope change and
    // Enter can arrive together with a new directory snapshot.
    fn edit_field(&mut self) {
        self.query.text().clone_into(&mut self.text);
        self.parse_edit();
    }

    fn parse_edit(&mut self) {
        self.fresh = true;
        // Enter belongs to this edit and scope. Catalog refreshes of the
        // same query go through request() and keep it queued.
        self.enter_queued = false;
        let (scope, query) = scoped_query(&self.text);
        self.effective_scope = scope.unwrap_or(self.scope);
        self.wanted = Arc::new(Query::new(query));
    }

    fn apply_input(&mut self, directory: Option<&Arc<DirectorySnap>>, edited: bool) {
        let mut rerank = edited;
        if let Some(snap) = directory {
            rerank |= self.sync_machines(&snap.machines);
            let behind = self.sessions_behind(snap.generation);
            // A wake may have finished the query since the last frame.
            // Until that frame runs, its queued Enter still belongs to
            // the latest directory, not the intermediate selection.
            if self.enter_queued && (behind || rerank) {
                self.fresh = true;
            }
            if self.waiting_for_sessions() {
                self.catalog.after_build = Some(Arc::clone(snap));
                self.take();
                return;
            }
            if behind {
                // sync requests a rank immediately or on build completion.
                self.sync_sessions(snap);
                return;
            }
        }
        if rerank {
            self.request();
        } else if directory.is_some() {
            self.take();
        }
    }

    fn waiting_for_sessions(&self) -> bool {
        self.fresh && self.wants_sessions() && self.catalog.building
    }

    /// Asks for the wanted list and takes the answer if already done.
    fn request(&mut self) {
        if self.waiting_for_sessions() {
            return;
        }
        let corpus = self.catalog.corpus();
        self.ranker.rank(Job {
            corpus,
            scope: self.effective_scope,
            query: Arc::clone(&self.wanted),
            // only empty-query suggestions hide the open session.
            context: if self.wanted.text().is_empty() {
                self.context.clone()
            } else {
                None
            },
            prev: Some(Arc::clone(&self.ranked)),
            keep: self.target_to_keep(),
        });
        self.take();
    }

    /// Whether a result waits for [`Palette::poll`].
    pub fn ready(&self) -> bool {
        self.ranker.ready()
    }

    /// Takes what the worker finished: session items to build lists
    /// over, files, and the newest list. Returns whether the rows or the
    /// selection changed.
    pub fn poll(&mut self) -> bool {
        self.follow(None)
    }

    /// Brings the session items to `snap` when given, takes what the
    /// worker finished, and returns whether what is drawn differs from
    /// what it was on entry. Both steps count: a small corpus is ranked
    /// where `sync_sessions` asks, which takes the answer there, so a
    /// poll alone would find nothing new for a change that did draw.
    pub(crate) fn follow(&mut self, snap: Option<&Arc<DirectorySnap>>) -> bool {
        let before = Shown::of(self);
        if let Some(snap) = snap {
            self.apply_input(Some(snap), false);
        } else {
            self.take();
        }
        !before.same(self)
    }

    /// Blocks until the worker has nothing to do, and takes what it
    /// did: for a test or a harness that cannot go on without the list.
    pub fn settle(&mut self) -> bool {
        let mut changed = false;
        loop {
            self.ranker.wait_idle();
            let adopted = self.take();
            changed |= adopted;
            if !adopted && !self.ranker.ready() {
                return changed;
            }
        }
    }

    /// Takes what the worker finished; returns whether it took anything,
    /// which may draw the same rows as before.
    fn take(&mut self) -> bool {
        let Some(taken) = self.ranker.take() else {
            return false;
        };
        let mut changed = false;
        if let Some(built) = taken.build {
            let catalog = &mut self.catalog;
            catalog.sessions = built.items;
            catalog.seen = Some((built.generation, built.rows));
            catalog.building = false;
            catalog.corpus = None;
            // Catch up only the session rows. Replaying the entire snapshot
            // can put back an obsolete machine list after a scope change.
            if let Some(snap) = catalog.after_build.take()
                && self.sessions_behind(snap.generation)
            {
                self.sync_sessions(&snap);
            } else {
                self.request();
            }
            changed = true;
        }
        if let Some(files) = taken.files {
            self.catalog.files_building = false;
            self.catalog.files = files;
            self.catalog.corpus = None;
            if self.effective_scope == Scope::Files || self.fresh {
                self.request();
            }
            changed = true;
        }
        if let Some((seq, ranked)) = taken.rank
            && seq == self.ranker.wanted()
            // a rank from before the build may already be in flight.
            && !self.waiting_for_sessions()
        {
            self.show(ranked);
            changed = true;
        }
        changed
    }

    /// Puts a finished list on screen, and the selection with it.
    fn show(&mut self, ranked: Ranked) {
        let before = self.target_to_keep();
        let found = if ranked.kept == before {
            ranked.kept_at
        } else {
            before.as_ref().and_then(|target| {
                ranked.order.iter().position(|&at| {
                    ranked
                        .corpus
                        .item(at)
                        .is_some_and(|item| item.target == *target)
                })
            })
        };
        self.ranked = Arc::new(ranked);
        if std::mem::take(&mut self.fresh) {
            self.disarmed = false;
            self.moved = false;
            self.selected = (!self.ranked.order.is_empty()).then_some(0);
            self.top = 0;
        } else if !self.moved && found.is_some() {
            // a list that reordered under a reader who has not chosen
            // anything, its selected row still there: the first row is
            // the one selected (a removed row still disarms Enter)
            self.disarmed = false;
            self.selected = (!self.ranked.order.is_empty()).then_some(0);
            self.top = 0;
        } else {
            self.selected = if before.is_some() {
                self.disarmed |= found.is_none();
                found
            } else if self.disarmed {
                None
            } else {
                (!self.ranked.order.is_empty()).then_some(0)
            };
        }
        self.keep_in_view();
    }

    /// Scrolls the least that shows the selected row.
    fn keep_in_view(&mut self) {
        let Some(selected) = self.selected else {
            self.top = 0;
            return;
        };
        if selected < self.top {
            self.top = selected;
        } else if selected >= self.top + SHOWN {
            self.top = selected + 1 - SHOWN;
        }
        self.top = self.top.min(self.len().saturating_sub(SHOWN));
    }

    /// Up (negative) and Down: the selection wraps around.
    pub fn move_by(&mut self, delta: isize) {
        if self.is_empty() {
            return;
        }
        let n = self.len().cast_signed();
        let at = self
            .selected
            .map_or(if delta < 0 { 0 } else { -1 }, usize::cast_signed);
        self.selected = Some((at + delta).rem_euclid(n).cast_unsigned());
        self.moved = true;
        self.disarmed = false;
        self.keep_in_view();
    }

    /// Scrolls the list by `rows` without moving the selection.
    pub fn scroll_by(&mut self, rows: isize) {
        let most = self.len().saturating_sub(SHOWN);
        self.top = self.top.saturating_add_signed(rows).min(most);
    }

    /// The target Enter or Tab runs: none when nothing is selected, none
    /// after a refresh removed the selected row, and none until the
    /// list is for the query: Enter then waits for it (see
    /// [`Palette::take_queued_enter`]).
    pub fn enter(&mut self) -> Option<Target> {
        self.enter_queued = self.fresh;
        if self.fresh {
            return None;
        }
        if self.disarmed {
            return None;
        }
        self.selected_target().filter(|target| self.can_run(target))
    }

    // The old rows stay visible during a rebuild, but no longer authorize opens.
    fn can_run(&self, target: &Target) -> bool {
        !matches!(target, Target::File(_))
            || (!self.catalog.files_building
                && Arc::ptr_eq(&self.ranked.corpus.files, &self.catalog.files))
    }

    /// Whether an Enter waited for the list and the list is in.
    pub fn take_queued_enter(&mut self) -> bool {
        !self.fresh && std::mem::take(&mut self.enter_queued)
    }

    /// Selects the row of `target` and returns it, for a click.
    pub fn pick(&mut self, target: &Target) -> Option<Target> {
        if !self.can_run(target) {
            return None;
        }
        let row =
            (0..self.len()).find(|&at| self.row(at).is_some_and(|item| item.target == *target))?;
        self.selected = Some(row);
        self.moved = true;
        self.disarmed = false;
        self.selected_target()
    }

    /// Picks the scope of the bar, keeping the query without its prefix.
    pub fn choose_scope(&mut self, scope: Scope) {
        self.edit_scope(scope);
        self.request();
    }

    fn edit_scope(&mut self, scope: Scope) {
        let (_, query) = scoped_query(self.query.text());
        query.clone_into(&mut self.text);
        self.scope = scope;
        self.query.set_text(&self.text);
        self.parse_edit();
        self.focus = true;
    }

    /// Cmd-K or Cmd-P while the palette shows: another scope clears the
    /// query and changes to it.
    pub fn switch_to(&mut self, scope: Scope) {
        self.switch_with_directory(scope, None);
    }

    pub(crate) fn switch_with_directory(
        &mut self,
        scope: Scope,
        directory: Option<&Arc<DirectorySnap>>,
    ) {
        self.scope = scope;
        self.query.set_text("");
        self.text.clear();
        self.parse_edit();
        self.apply_input(directory, true);
    }

    /// The count line over the list, made again when the selection or the
    /// count moves.
    pub(crate) fn count_line(&mut self) -> &str {
        if self.effective_scope == Scope::Files && self.files == Files::Partial {
            return "Partial results: some folders were not fully listed.";
        }
        let key = (self.selected, self.len());
        if self.count.0 != Some(key) {
            let tail = if cfg!(target_os = "macos") {
                "\u{b7} ⌃1\u{2013}6 scope \u{b7} \u{2191}\u{2193} select \u{b7} ⎋ close"
            } else {
                "\u{b7} Ctrl+1\u{2013}6 scope \u{b7} \u{2191}\u{2193} select \u{b7} Esc close"
            };
            self.count.1 = match key.0 {
                Some(at) => format!("{} of {} results {tail}", at + 1, key.1),
                None => format!("{} results {tail}", key.1),
            };
            self.count.0 = Some(key);
        }
        &self.count.1
    }

    /// The footer's line for the selected row: why it matched and what
    /// Enter does, made again when the list or the selection moves.
    pub(crate) fn footer_line(&mut self) -> &str {
        let Some(at) = self.selected else {
            return "";
        };
        let key = (Arc::as_ptr(&self.ranked) as usize, at);
        if self.footer.0 != Some(key) {
            let line = self
                .row(at)
                .map(|item| format!("{} \u{b7} {}", self.reason(item), item.hint()))
                .unwrap_or_default();
            self.footer = (Some(key), line);
        }
        &self.footer.1
    }

    /// What the list says when it has no row to show.
    pub fn note(&self) -> &str {
        if self.disarmed {
            return "Selected result is no longer available. Use arrows to select another.";
        }
        if self.effective_scope == Scope::Files {
            match &self.files {
                Files::Loading | Files::NotRequested => return "Loading workspace files...",
                Files::Failed(error) => return error,
                Files::Unavailable => return "Open a session to search its workspace files.",
                Files::Partial if !self.fresh => return "No matches in partial results.",
                Files::Ready | Files::Partial => {}
            }
        }
        if self.fresh {
            return "Searching...";
        }
        "No matches. Try a shorter query or another scope."
    }

    /// Why the selected row matched, for the footer.
    pub fn reason(&self, item: &Item) -> &'static str {
        if self.ranked.query.text().is_empty() {
            "Suggested destination"
        } else {
            item.fields
                .rank(&self.ranked.query.matcher(false))
                .map_or("Match", Rank::reason)
        }
    }

    /// Counts all file submissions, including jobs replaced before they ran.
    #[cfg(test)]
    pub(crate) fn file_submissions(&self) -> u64 {
        self.ranker.file_submissions()
    }

    /// Calls `hook` as a job of the worker is about to publish, with its
    /// kind and number: a test parks the job there.
    #[cfg(test)]
    pub(crate) fn hook(&self, hook: Arc<dyn Fn(&'static str, u64) + Send + Sync>) {
        self.ranker.set_hook(hook);
    }
}

#[cfg(test)]
mod tests;

/// What the list draws, kept across [`Palette::poll`] to tell a result
/// that changed the rows from one that did not: the worker answers each
/// generation of the directory, and most answers draw the same rows.
struct Shown {
    ranked: Arc<Ranked>,
    top: usize,
    selected: Option<usize>,
    disarmed: bool,
    /// Where and how long the note was: its text is a literal or the
    /// files' error, which does not change under the same address.
    note: (usize, usize),
}

impl Shown {
    fn of(palette: &Palette) -> Self {
        Self {
            ranked: Arc::clone(&palette.ranked),
            top: palette.top,
            selected: palette.selected,
            disarmed: palette.disarmed,
            note: Self::note_of(palette),
        }
    }

    fn note_of(palette: &Palette) -> (usize, usize) {
        let note = palette.note();
        (note.as_ptr() as usize, note.len())
    }

    /// Whether `palette` draws what this was taken from: the same rows in
    /// view, selection and length.
    fn same(&self, palette: &Palette) -> bool {
        let (old, new) = (&*self.ranked, &*palette.ranked);
        if Arc::ptr_eq(&self.ranked, &palette.ranked) {
            return self.top == palette.top
                && self.selected == palette.selected
                && self.disarmed == palette.disarmed
                && self.note == Self::note_of(palette);
        }
        let len = new.order.len();
        if self.top != palette.top
            || self.selected != palette.selected
            || self.disarmed != palette.disarmed
            || self.note != Self::note_of(palette)
            || old.order.len() != len
        {
            return false;
        }
        (palette.top..len.min(palette.top + SHOWN)).all(|row| {
            match (
                old.corpus.item(old.order[row]),
                new.corpus.item(new.order[row]),
            ) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b) || a.draws_as(b),
                (None, None) => true,
                _ => false,
            }
        })
    }
}
