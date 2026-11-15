//! The command palette (`docs/ev-view/commands.md`, "Palette"): Cmd-K
//! searches sessions, commands, actions and machines in one list, and
//! Cmd-P the files of the open session's workspace. This module is the
//! model, ported from the old viewer's `root/palette.rs`: the scopes, the
//! items, the ranking, the selection and what Enter means. `view` draws
//! it as a modal layer and `palette_ops` carries out what it chose.
//!
//! The palette holds no live data: the window builds its items when it
//! opens and again whenever the directory moves, and keeps the selected
//! target through a refresh. A target that a refresh removed disarms
//! Enter until the reader selects another row.

pub mod search;
mod view;

use ev_live::SessionKey;
use ev_ui::TextFieldState;

use crate::keys::Action;
pub use view::{Out, declare};

use search::{Query, Rank};

/// The rows shown at once.
pub const SHOWN: usize = 10;
/// A row's height.
pub const ROW_HEIGHT: f32 = 36.0;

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
            Self::Action(action) => (3u8, format!("{action:?}")).hash(&mut hasher),
            Self::Machine(name) => (4u8, name).hash(&mut hasher),
        }
        hasher.finish()
    }
}

thread_local! {
    static BUILT: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// How many items the calling thread has built (formatted and folded)
/// since it started. The window's thread is the UI thread: a test or a
/// perf case reads it before and after a frame to count the items the
/// frame paid for, which does not depend on the machine's load.
pub fn built_here() -> u64 {
    BUILT.with(std::cell::Cell::get)
}

fn built() {
    BUILT.with(|count| count.set(count.get() + 1));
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
    name_key: String,
    key: String,
    /// What Enter does.
    pub target: Target,
    /// Current and archived sessions stay searchable but are not
    /// suggestions.
    pub hide_default: bool,
}

impl Item {
    /// An item whose match context is its detail.
    pub fn new(kind: &'static str, label: String, detail: String, target: Target) -> Self {
        built();
        Self {
            kind,
            name_key: search::fold(&label),
            key: search::fold(&detail),
            context: detail.clone(),
            label,
            detail,
            target,
            hide_default: false,
        }
    }

    /// A session: matched by its title and by its project, machine,
    /// status, directory and ID.
    pub fn session(label: String, detail: String, context: String, key: SessionKey) -> Self {
        built();
        Self {
            kind: "Session",
            name_key: search::fold(&label),
            key: search::fold(&context),
            label,
            detail,
            context,
            target: Target::Session(key),
            hide_default: false,
        }
    }

    /// A file of the workspace.
    pub fn file(path: String) -> Self {
        built();
        let (dir, name) = path.rsplit_once('/').unwrap_or(("", &path));
        Self {
            kind: "File",
            label: name.to_owned(),
            detail: dir.to_owned(),
            context: path.clone(),
            name_key: search::fold(name),
            key: search::fold(&path),
            target: Target::File(path),
            hide_default: false,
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
                    Action::Unbuilt("app.changes"),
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
        match self.target {
            Target::Command(_) => "Enter to write command into message box",
            Target::Action(_) => "Enter to run action",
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
    /// Nowhere in particular.
    Nowhere,
}

/// The palette that is open.
pub struct Palette {
    items: Vec<Item>,
    /// All ranked indices, not just the visible ten.
    shown: Vec<usize>,
    scored: Vec<(Rank, usize)>,
    defaults: [Vec<usize>; 4],
    selected: Option<usize>,
    /// A removed target disarms Enter until explicit navigation or
    /// editing.
    disarmed: bool,
    scope: Scope,
    effective_scope: Scope,
    parsed: Query,
    /// The text the list was last filtered for.
    text: String,
    /// The query field.
    pub query: TextFieldState,
    /// The session the palette was opened over: the palette closes when
    /// another shows.
    pub context: Option<SessionKey>,
    /// Where the workspace's files stand.
    pub files: Files,
    /// The first row in view.
    top: usize,
    /// The generation of the directory the sessions were taken from.
    pub directory: u64,
    /// Where the keyboard returns to.
    pub back: Return,
    /// The query field takes the keyboard in the next frame.
    pub focus: bool,
}

impl Palette {
    /// A palette over `items` in `scope`.
    pub fn new(mut items: Vec<Item>, scope: Scope) -> Self {
        // stable file indices let listing refreshes leave file results
        // untouched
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
            query: TextFieldState::new(),
            context: None,
            files: Files::NotRequested,
            top: 0,
            directory: 0,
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

    /// The parsed query, for highlights.
    pub(crate) fn parsed(&self) -> &Query {
        &self.parsed
    }

    /// How many rows the list has.
    pub fn len(&self) -> usize {
        self.shown.len()
    }

    /// Whether the list is empty.
    pub fn is_empty(&self) -> bool {
        self.shown.is_empty()
    }

    /// The row at `row` of the list.
    pub fn row(&self, row: usize) -> Option<&Item> {
        self.shown.get(row).map(|&i| &self.items[i])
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

    /// The text the list was filtered for.
    pub fn text(&self) -> &str {
        &self.text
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
            .and_then(|at| self.shown.get(at))
            .map(|&i| self.items[i].target.clone())
    }

    /// Takes new candidates without silently substituting another Enter
    /// target: `files` says which kind `items` are.
    pub fn replace_items(&mut self, items: Vec<Item>, files: bool) {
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
            return;
        }
        let selected = self.selected_target();
        if files {
            self.items.splice(..file_count, items);
        } else {
            self.items.truncate(file_count);
            self.items.extend(items);
        }
        let text = self.text.clone();
        self.rank(&text, false);
        self.selected = if let Some(target) = selected {
            let found = self
                .shown
                .iter()
                .position(|&i| self.items[i].target == target);
            self.disarmed |= found.is_none();
            found
        } else if self.disarmed {
            None
        } else {
            (!self.shown.is_empty()).then_some(0)
        };
        self.keep_in_view();
    }

    /// The workspace's files came in, or did not.
    pub fn set_files(&mut self, files: Result<Vec<Item>, String>) {
        match files {
            Ok(items) => {
                self.files = Files::Ready;
                self.replace_items(items, true);
            }
            Err(error) => self.files = Files::Failed(error),
        }
    }

    /// Filters for `query` and selects the first row.
    pub fn filter(&mut self, query: &str) {
        query.clone_into(&mut self.text);
        self.rank(query, true);
        self.disarmed = false;
        self.selected = (!self.shown.is_empty()).then_some(0);
        self.top = 0;
        self.keep_in_view();
    }

    fn rank(&mut self, text: &str, restrict: bool) {
        let (scope, query) = scoped_query(text);
        let effective_scope = scope.unwrap_or(self.scope);
        let parsed = Query::new(query);
        // with unchanged candidates and scope, a strict normalized suffix
        // only strengthens the last token or adds requirements; empty
        // suggestions exclude targets that nonempty queries must search
        // again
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

    /// The suggestions of an empty All query: one of each kind in turn,
    /// the common actions and commands first.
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
        self.top = self.top.min(self.shown.len().saturating_sub(SHOWN));
    }

    /// Up (negative) and Down: the selection wraps around.
    pub fn move_by(&mut self, delta: isize) {
        if self.shown.is_empty() {
            return;
        }
        let n = self.shown.len().cast_signed();
        let at = self
            .selected
            .map_or(if delta < 0 { 0 } else { -1 }, usize::cast_signed);
        self.selected = Some((at + delta).rem_euclid(n).cast_unsigned());
        self.disarmed = false;
        self.keep_in_view();
    }

    /// Scrolls the list by `rows` without moving the selection.
    pub fn scroll_by(&mut self, rows: isize) {
        let most = self.shown.len().saturating_sub(SHOWN);
        self.top = self.top.saturating_add_signed(rows).min(most);
    }

    /// The target Enter or Tab runs: none when nothing is selected, and
    /// none after a refresh removed the selected row.
    pub fn enter(&self) -> Option<Target> {
        if self.disarmed {
            return None;
        }
        self.selected_target()
    }

    /// Selects the row of `target` and returns it, for a click.
    pub fn pick(&mut self, target: &Target) -> Option<Target> {
        let row = self
            .shown
            .iter()
            .position(|&i| self.items[i].target == *target)?;
        self.selected = Some(row);
        self.disarmed = false;
        self.selected_target()
    }

    /// Picks the scope of the bar, keeping the query without its prefix.
    pub fn choose_scope(&mut self, scope: Scope) {
        let text = self.query.text().to_owned();
        let (_, query) = scoped_query(&text);
        let query = query.to_owned();
        self.scope = scope;
        self.query.set_text(&query);
        self.filter(&query);
        self.focus = true;
    }

    /// Cmd-K or Cmd-P while the palette shows: another scope clears the
    /// query and changes to it.
    pub fn switch_to(&mut self, scope: Scope) {
        self.scope = scope;
        self.query.set_text("");
        self.filter("");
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
                Files::Ready => {}
            }
        }
        "No matches. Try a shorter query or another scope."
    }

    /// Why the selected row matched, for the footer.
    pub fn reason(&self, item: &Item) -> &'static str {
        if self.parsed.text.is_empty() {
            "Suggested destination"
        } else {
            search::rank(&item.name_key, &item.key, &self.parsed).map_or("Match", Rank::reason)
        }
    }
}

#[cfg(test)]
mod tests;
