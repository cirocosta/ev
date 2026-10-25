//! Memory: the facts ev keeps for a session, a machine, and a project,
//! shown and edited in place. One panel serves the session's inspector,
//! the machine page, and a project's page; it redraws only itself when
//! facts change, and asks its server again only after a change.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use ev_client::{Client, FactChange, FactDraft, MemoryList, Proposal, Tidy};
use ev_protocol::{Fact, LEVEL_MACHINE, LEVEL_PROJECT, LEVEL_SESSION, MemoryUse, Time, Version};
use gpui::{
    AnyElement, AppContext as _, Context, Div, ElementId, Entity, EventEmitter, FontWeight,
    IntoElement, ListAlignment, ListState, ParentElement, Render, Styled, Subscription, Task,
    Window, div, prelude::*, px,
};

use crate::cards::{self, clickable};
use crate::editor::{Editor, EditorEvent};
use crate::feed::{self, Watched};
use crate::icons::{self, Icon};
use crate::theme;

pub(crate) mod demo;
#[cfg(feature = "perf")]
pub mod perf;
#[cfg(test)]
mod sidebar_tests;

/// How many facts a panel draws before it offers to show the rest: a
/// page of 200 facts would take tens of milliseconds a frame.
const SHOWN: usize = 40;
const GROUP_SHOWN: usize = 3;

/// A fact in a session's panel shows about three lines of the
/// inspector, cut at a word, until the reader asks for more.
const CLAMP_CHARS: usize = 90;

/// How long a forgotten fact can be brought back with Undo.
const UNDO_FOR: Duration = Duration::from_secs(10);

/// How long the panel waits after a change before it asks again, so a
/// burst of changes costs one request.
const SETTLE: Duration = Duration::from_millis(120);

/// Whose facts a panel shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scope {
    /// What a session saw and wrote, and its own facts.
    Session(String),
    /// A project's facts, by key.
    Project(String),
    /// The facts of the machine whose server the client reaches.
    Machine,
}

impl Scope {
    fn level(&self) -> &'static str {
        match self {
            Scope::Session(_) => LEVEL_SESSION,
            Scope::Project(_) => LEVEL_PROJECT,
            Scope::Machine => LEVEL_MACHINE,
        }
    }
}

/// Asks the session view to show the item where a fact was met.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JumpTo(pub usize, pub usize);

/// Asks the window to open the session that added a fact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenSource {
    pub machine: String,
    pub session: String,
}

/// A fact as a row shows it: its current version and, in a session, how
/// the session met it.
#[derive(Debug, Clone, PartialEq)]
pub struct Shown {
    pub fact: Fact,
    /// Where the session's memory call last wrote it, and the action.
    pub written: Option<((usize, usize), String)>,
    /// Where a memory message or search first showed it.
    pub recalled: Option<(usize, usize)>,
    /// Whether the server still keeps it.
    pub gone: Gone,
    /// Its text as inline Markdown, parsed once.
    pub inline: crate::markdown::Inline,
}

impl Shown {
    fn new(fact: Fact, gone: Gone) -> Self {
        let inline = crate::markdown::inline(&fact.text);
        Self {
            fact,
            written: None,
            recalled: None,
            gone,
            inline,
        }
    }
}

/// What became of a fact the session met.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Gone {
    /// The server keeps it.
    No,
    /// A person or the model forgot it since.
    Forgotten,
    /// Consolidation merged it into the fact with this id.
    Replaced(String),
}

/// The second line of a session's row in words: a link to where the
/// session met the fact, and what became of the fact since, if anything.
fn provenance(row: &Shown) -> (Option<&'static str>, Option<&'static str>) {
    let action = row.written.as_ref().map(|(_, a)| a.as_str());
    let link = match action {
        Some("update") => Some("Updated in this session"),
        Some("forget") => Some("Forgotten in this session"),
        Some(_) => Some("Added in this session"),
        None => row.recalled.map(|_| "Recalled in this session"),
    };
    let state = match &row.gone {
        Gone::No => None,
        Gone::Replaced(_) => Some("Replaced by consolidation"),
        // the link already says it when the session forgot it.
        Gone::Forgotten if action == Some("forget") => None,
        Gone::Forgotten => Some("Forgotten since"),
    };
    (link, state)
}

/// The fact being edited, or the new one being written.
struct Editing {
    /// The fact's id, empty for a new fact.
    id: String,
    editor: Entity<Editor>,
    saving: bool,
    take_focus: bool,
    _events: Subscription,
}

/// A change the server refused: the fact it was for, empty for a new
/// fact, and why in the words a reader needs.
struct Refusal {
    id: String,
    text: String,
}

/// A fact just forgotten, which Undo brings back while it shows.
struct Undo {
    fact: Fact,
    _expire: Task<()>,
}

// keys describe ownership, not the machine or session that wrote a fact.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum GroupKey {
    Project(String),
    Machine,
    Session(String),
    Other(String, String),
}

impl GroupKey {
    fn of(fact: &Fact) -> Self {
        match fact.level.as_str() {
            LEVEL_PROJECT => Self::Project(fact.scope.clone()),
            LEVEL_MACHINE => Self::Machine,
            LEVEL_SESSION => Self::Session(fact.scope.clone()),
            _ => Self::Other(fact.level.clone(), fact.scope.clone()),
        }
    }

    fn id(&self, control: &str) -> String {
        format!("memory-{control}-{self:?}")
    }

    fn title(&self, scope: &Scope) -> String {
        match self {
            Self::Project(key) if key.is_empty() => "Project".into(),
            Self::Project(key) => format!(
                "Project · {}",
                key.strip_prefix("github.com/").unwrap_or(key)
            ),
            Self::Machine => "Machine".into(),
            Self::Session(id) if matches!(scope, Scope::Session(current) if current == id) => {
                "This session".into()
            }
            Self::Session(id) => format!("Session · {}", id.chars().take(8).collect::<String>()),
            Self::Other(level, _) => cards::capitalize(level),
        }
    }
}

struct FactGroup {
    key: GroupKey,
    rows: Vec<usize>,
}

#[derive(Default)]
struct RevealedPositions {
    protected: bool,
    positions: Vec<usize>,
}

struct GroupReveal {
    open: bool,
    limit: usize,
}

impl GroupReveal {
    fn new(key: &GroupKey) -> Self {
        Self {
            open: matches!(key, GroupKey::Project(_)),
            limit: GROUP_SHOWN,
        }
    }
}

pub struct MemoryPanel {
    client: Client,
    connection: u64,
    uncertain_writes: bool,
    scope: Scope,
    /// The facts as the server last listed them, by id, forgotten ones
    /// left out; `None` before the first answer or from a server without
    /// memory.
    current: Option<HashMap<String, Fact>>,
    /// The order the server listed them in: pinned first, then newest.
    order: Vec<String>,
    /// How the session met facts, from its log.
    uses: Vec<MemoryUse>,
    /// Facts whose latest change consolidation made, with why.
    tidied: HashMap<String, Tidy>,
    /// Forgotten facts consolidation merged into another, by that one.
    replaced: HashMap<String, String>,
    /// Long facts the reader opened in full, in a session's panel.
    expanded: HashSet<String>,
    /// The rows to draw, built when the facts change, not per frame.
    rows: Vec<Shown>,
    /// Session-only groups, rebuilt with the rows rather than on every frame.
    groups: Vec<FactGroup>,
    /// id to (group, position), rebuilt with grouped rows.
    positions: HashMap<String, (usize, usize)>,
    reveals: HashMap<GroupKey, GroupReveal>,
    /// The latest successful edit stays visible until the reader folds it away.
    saved: Option<String>,
    proposals: Vec<Proposal>,
    pub project: String,
    machine: String,
    /// Why the server could not list the facts.
    error: Option<String>,
    /// The last change the server refused, shown under its fact until
    /// the next edit; a listing does not clear it.
    refusal: Option<Refusal>,
    editing: Option<Editing>,
    undo: Option<Undo>,
    /// The fact whose move choices show.
    moving: Option<String>,
    /// The fact under the pointer, the only row that builds its hidden
    /// actions.
    hovered: Option<String>,
    /// Every fact shows, rather than the first `SHOWN`.
    all: bool,
    /// Facts with a change on its way.
    busy: HashSet<String>,
    /// Counts the panel's renders, for tests of how often it redraws.
    pub renders: u64,
    #[cfg(test)]
    render_row_visits: std::cell::Cell<usize>,
    settling: Option<Task<()>>,
    /// A change arrived while a listing was on its way: list again.
    dirty: bool,
    /// The fact a forget is on its way for, which Undo offers once the
    /// server forgot it.
    forgetting: Option<Fact>,
    /// Follows the store while the panel lives, from the first listing.
    watching: Option<Task<()>>,
}

impl EventEmitter<JumpTo> for MemoryPanel {}
impl EventEmitter<OpenSource> for MemoryPanel {}

impl MemoryPanel {
    pub fn new(client: Client, scope: Scope, cx: &mut Context<Self>) -> Self {
        let mut panel = Self::detached(client, scope);
        panel.refresh(cx);
        panel
    }

    /// Keeps the panel's state when discovery finds a new server address.
    pub fn set_client(&mut self, client: Client, cx: &mut Context<Self>) {
        if self.client.endpoint() != client.endpoint() {
            self.connection += 1;
            self.settling = None;
            self.watching = None;
            self.client = client;
            self.uncertain_writes |= !self.busy.is_empty();
            self.busy.clear();
            self.forgetting = None;
            self.undo = None;
            if let Some(editing) = &mut self.editing {
                editing.saving = false;
            }
        }
        self.refresh(cx);
    }

    /// A panel that asks its server nothing, for tests and benchmarks.
    pub fn detached(client: Client, scope: Scope) -> Self {
        Self {
            client,
            connection: 0,
            uncertain_writes: false,
            scope,
            current: None,
            order: Vec::new(),
            uses: Vec::new(),
            tidied: HashMap::new(),
            replaced: HashMap::new(),
            expanded: HashSet::new(),
            rows: Vec::new(),
            groups: Vec::new(),
            positions: HashMap::new(),
            reveals: HashMap::new(),
            saved: None,
            proposals: Vec::new(),
            project: String::new(),
            machine: String::new(),
            error: None,
            refusal: None,
            editing: None,
            undo: None,
            moving: None,
            hovered: None,
            all: false,
            busy: HashSet::new(),
            renders: 0,
            #[cfg(test)]
            render_row_visits: std::cell::Cell::new(0),
            settling: None,
            dirty: false,
            forgetting: None,
            watching: None,
        }
    }

    /// Takes how the session met facts, as its log now says; the server
    /// is asked again only when the log names a fact the panel lacks or
    /// a session call wrote one.
    pub fn set_uses(&mut self, uses: &[MemoryUse], cx: &mut Context<Self>) {
        if self.uses == uses {
            return;
        }
        let stale = uses.iter().any(|u| {
            let known = self.current.as_ref().and_then(|c| c.get(&u.fact.id));
            known.is_none_or(|f| f.text != u.fact.text || f.level != u.fact.level)
        });
        self.uses = uses.to_vec();
        self.rebuild_rows();
        if stale {
            self.refresh(cx);
        }
        cx.notify();
    }

    /// Holds a listing, as if the server had answered it.
    pub fn set_list(&mut self, mut list: MemoryList, proposals: Vec<Proposal>) {
        // a session's listing holds forgotten facts, to tell what became
        // of those it met; only kept facts show as kept.
        let mut facts = std::mem::take(&mut list.facts);
        facts.retain(|f| !f.forgotten);
        self.replaced = std::mem::take(&mut list.replaced);
        self.order = facts.iter().map(|f| f.id.clone()).collect();
        self.current = Some(facts.into_iter().map(|f| (f.id.clone(), f)).collect());
        if !list.project.is_empty() {
            self.project = std::mem::take(&mut list.project);
        }
        if !list.machine.is_empty() {
            self.machine = std::mem::take(&mut list.machine);
        }
        self.proposals = proposals.into_iter().filter(|p| self.concerns(p)).collect();
        self.tidied = list.tidied;
        self.rebuild_rows();
    }

    fn rebuild_rows(&mut self) {
        self.rows = self.shown();
        self.groups.clear();
        self.positions.clear();
        if !matches!(self.scope, Scope::Session(_)) {
            return;
        }
        let mut groups = std::collections::BTreeMap::<GroupKey, Vec<usize>>::new();
        for (ix, row) in self.rows.iter().enumerate() {
            groups.entry(GroupKey::of(&row.fact)).or_default().push(ix);
        }
        self.groups = groups
            .into_iter()
            .map(|(key, rows)| FactGroup { key, rows })
            .collect();
        for (group, rows) in self.groups.iter().enumerate() {
            for (position, &row) in rows.rows.iter().enumerate() {
                self.positions
                    .insert(self.rows[row].fact.id.clone(), (group, position));
            }
        }
    }

    fn protected_ids(&self) -> impl Iterator<Item = &str> {
        self.editing
            .as_ref()
            .map(|e| e.id.as_str())
            .into_iter()
            .chain(self.moving.as_deref())
            .chain(self.refusal.as_ref().map(|r| r.id.as_str()))
            .chain(self.busy.iter().map(String::as_str))
    }

    /// only active feedback ids need resolving, never the hidden rows.
    fn revealed_positions(&self) -> HashMap<usize, RevealedPositions> {
        let mut groups = HashMap::<usize, RevealedPositions>::new();
        for (id, protected) in self
            .protected_ids()
            .map(|id| (id, true))
            .chain(self.saved.as_deref().map(|id| (id, false)))
        {
            if let Some(&(group, position)) = self.positions.get(id) {
                let entry = groups.entry(group).or_default();
                entry.protected |= protected;
                entry.positions.push(position);
            }
        }
        for positions in groups.values_mut() {
            positions.positions.sort_unstable();
            positions.positions.dedup();
        }
        groups
    }

    fn group_protected(&self, key: &GroupKey) -> bool {
        self.protected_ids().any(|id| {
            self.positions
                .get(id)
                .is_some_and(|&(group, _)| self.groups[group].key == *key)
        })
    }

    fn reveal_saved(&mut self, fact: &Fact) {
        if matches!(self.scope, Scope::Session(_)) && !fact.forgotten {
            let key = GroupKey::of(fact);
            self.reveals
                .entry(key.clone())
                .or_insert_with(|| GroupReveal::new(&key))
                .open = true;
            self.saved = Some(fact.id.clone());
        }
    }

    fn clear_saved(&mut self, key: &GroupKey) {
        if self
            .saved
            .as_ref()
            .and_then(|id| self.positions.get(id))
            .is_some_and(|&(group, _)| self.groups[group].key == *key)
        {
            self.saved = None;
        }
    }

    fn group_open(&self, group: &FactGroup) -> bool {
        self.reveals
            .get(&group.key)
            .map_or(matches!(group.key, GroupKey::Project(_)), |r| r.open)
            || self.group_protected(&group.key)
    }

    fn group_limit(&self, key: &GroupKey) -> usize {
        self.reveals.get(key).map_or(GROUP_SHOWN, |r| r.limit)
    }

    fn show_more(&mut self, key: &GroupKey) {
        let limit = self.group_limit(key);
        let Ok(ix) = self.groups.binary_search_by(|group| group.key.cmp(key)) else {
            return;
        };
        let group = &self.groups[ix];
        let positions = self.revealed_positions();
        let exceptions = positions
            .get(&ix)
            .map_or(&[][..], |r| r.positions.as_slice());
        // advance by three genuinely hidden positions, skipping sparse feedback.
        let mut next = limit;
        let mut hidden = 0;
        let mut last_hidden = limit;
        while next < group.rows.len() && hidden < GROUP_SHOWN {
            if exceptions.binary_search(&next).is_err() {
                hidden += 1;
                last_hidden = next + 1;
            }
            next += 1;
        }
        let next = last_hidden;
        let reveal = self
            .reveals
            .entry(key.clone())
            .or_insert_with(|| GroupReveal::new(key));
        reveal.open = true;
        reveal.limit = next;
    }

    /// Whether a proposal is about a fact of this panel.
    fn concerns(&self, p: &Proposal) -> bool {
        match &self.scope {
            Scope::Session(id) => p.session == *id,
            Scope::Project(key) => {
                p.scope == *key
                    || self
                        .current
                        .as_ref()
                        .is_some_and(|c| c.contains_key(&p.fact))
            }
            Scope::Machine => {
                p.level == LEVEL_MACHINE
                    || self
                        .current
                        .as_ref()
                        .is_some_and(|c| c.contains_key(&p.fact))
            }
        }
    }

    pub(crate) fn refresh_client(&mut self, client: &Client, cx: &mut Context<Self>) {
        if self.client.endpoint() != client.endpoint() {
            self.set_client(Client::new(client.endpoint().clone(), self.client.id()), cx);
        }
    }

    /// Asks the server for the facts again, once changes settle.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.settling.is_some() {
            self.dirty = true;
            return;
        }
        let (client, scope) = (self.client.clone(), self.scope.clone());
        let generation = self.connection;
        self.settling = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SETTLE).await;
            let answer = cx
                .background_executor()
                .spawn(async move { list(&client, &scope) })
                .await;
            let _ = this.update(cx, |panel, cx| {
                if panel.connection != generation {
                    return;
                }
                panel.settling = None;
                match answer {
                    Ok((Some(list), proposals)) => {
                        if panel.watching.is_none() {
                            panel.watching = Some(panel.watch(list.seq, cx));
                        }
                        panel.set_list(list, proposals);
                        panel.error = None;
                    }
                    Ok((None, _)) => panel.error = Some("This server keeps no memory.".into()),
                    Err(err) => panel.error = Some(format!("Could not load memory: {err}")),
                }
                if std::mem::take(&mut panel.dirty) {
                    panel.refresh(cx);
                }
                cx.notify();
            });
        }));
    }

    /// Follows the store's changes after `seq` and lists again after
    /// each that concerns the panel.
    fn watch(&self, seq: u64, cx: &mut Context<Self>) -> Task<()> {
        let rx = feed::memory(self.client.clone(), seq);
        feed::deliver(rx, cx, |panel: &mut Self, watched, cx| {
            let concerns = match &watched {
                Watched::Version(v) => panel.concerns_version(v),
                Watched::Reconnected => true,
            };
            if concerns {
                panel.refresh(cx);
            }
        })
    }

    /// Whether a version the store wrote may change what the panel shows.
    fn concerns_version(&self, v: &Version) -> bool {
        let shown = self
            .current
            .as_ref()
            .is_some_and(|c| c.contains_key(&v.fact.id));
        shown
            || match &self.scope {
                Scope::Project(key) => v.fact.scope == *key,
                Scope::Machine => v.fact.level == LEVEL_MACHINE,
                Scope::Session(_) => v.fact.level == LEVEL_MACHINE || v.fact.scope == self.project,
            }
    }

    /// The facts to show, in order: in a session, those it met, then its
    /// own; elsewhere, all of the scope.
    pub fn shown(&self) -> Vec<Shown> {
        let empty = HashMap::new();
        let current = self.current.as_ref().unwrap_or(&empty);
        match &self.scope {
            Scope::Session(id) => session_rows(
                &self.uses,
                current,
                &self.order,
                id,
                self.current.is_some().then_some(&self.replaced),
            ),
            _ => self
                .order
                .iter()
                .filter_map(|id| current.get(id))
                .map(|f| Shown::new(f.clone(), Gone::No))
                .collect(),
        }
    }

    fn start_edit(&mut self, id: String, text: &str, cx: &mut Context<Self>) {
        let editor = cx.new(|cx| {
            let mut editor = Editor::new("A fact in one or two sentences", cx);
            editor.set_text(text, cx);
            editor
        });
        let events = cx.subscribe(&editor, |panel, _, e: &EditorEvent, cx| match e {
            EditorEvent::Send | EditorEvent::Queue => panel.save_edit(cx),
            EditorEvent::Interrupt => panel.cancel_edit(cx),
            EditorEvent::Complete
            | EditorEvent::Move(_)
            | EditorEvent::Pasted
            | EditorEvent::EditDraft => {}
        });
        self.moving = None;
        self.refusal = None;
        self.editing = Some(Editing {
            id,
            editor,
            saving: false,
            take_focus: true,
            _events: events,
        });
        cx.notify();
    }

    fn cancel_edit(&mut self, cx: &mut Context<Self>) {
        self.refusal = None;
        if self.editing.take().is_some() {
            cx.notify();
        }
    }

    fn save_edit(&mut self, cx: &mut Context<Self>) {
        let Some(editing) = self.editing.as_ref().filter(|e| !e.saving) else {
            return;
        };
        let text = editing
            .editor
            .read(cx)
            .text()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let id = editing.id.clone();
        let unchanged = self.fact(&id).is_some_and(|f| f.text == text);
        if text.is_empty() || unchanged {
            self.cancel_edit(cx);
            return;
        }
        if let Some(editing) = self.editing.as_mut() {
            editing.saving = true;
        }
        cx.notify();
        if id.is_empty() {
            let draft = FactDraft {
                level: self.scope.level().into(),
                scope: match &self.scope {
                    Scope::Session(id) => id.clone(),
                    Scope::Project(key) => key.clone(),
                    Scope::Machine => String::new(),
                },
                text,
                pinned: false,
            };
            let client = self.client.clone();
            self.send_result(cx, String::new(), move || client.add_fact(&draft).map(Some));
        } else {
            let change = FactChange {
                text: Some(text),
                ..self.change_of(&id)
            };
            self.change(id, change, cx);
        }
    }

    /// A change that names the session of a session fact.
    fn change_of(&self, id: &str) -> FactChange {
        let session = match (&self.scope, self.fact(id)) {
            (Scope::Session(session), _) => session.clone(),
            (_, Some(f)) if f.level == LEVEL_SESSION => f.scope.clone(),
            _ => String::new(),
        };
        FactChange {
            session,
            ..FactChange::default()
        }
    }

    fn fact(&self, id: &str) -> Option<&Fact> {
        let current = self.current.as_ref().and_then(|c| c.get(id));
        current.or_else(|| self.uses.iter().find(|u| u.fact.id == id).map(|u| &u.fact))
    }

    fn toggle_pin(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(pinned) = self.fact(id).map(|f| !f.pinned) else {
            return;
        };
        let change = FactChange {
            pinned: Some(pinned),
            ..self.change_of(id)
        };
        self.change(id.to_string(), change, cx);
    }

    /// Forgets a fact, which Undo brings back for a few seconds.
    pub fn forget(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(fact) = self.fact(id).cloned() else {
            return;
        };
        let change = FactChange {
            forgotten: Some(true),
            ..self.change_of(id)
        };
        self.forgetting = Some(fact);
        self.change(id.to_string(), change, cx);
    }

    /// Offers to bring back a fact the server just forgot.
    fn offer_undo(&mut self, fact: Fact, cx: &mut Context<Self>) {
        let expire = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(UNDO_FOR).await;
            let _ = this.update(cx, |panel, cx| {
                panel.undo = None;
                cx.notify();
            });
        });
        self.undo = Some(Undo {
            fact,
            _expire: expire,
        });
    }

    /// Brings back a fact the session met that was forgotten since.
    fn restore(&mut self, id: &str, cx: &mut Context<Self>) {
        let mut change = self.change_of(id);
        change.forgotten = Some(false);
        self.change(id.to_string(), change, cx);
    }

    fn undo_forget(&mut self, cx: &mut Context<Self>) {
        let Some(undo) = self.undo.take() else { return };
        let mut change = self.change_of(&undo.fact.id);
        if undo.fact.level == LEVEL_SESSION {
            change.session.clone_from(&undo.fact.scope);
        }
        change.forgotten = Some(false);
        self.change(undo.fact.id, change, cx);
    }

    /// Moves a fact to another level: the project of the session or the
    /// page, the machine, or the session.
    pub fn move_to(&mut self, id: &str, level: &str, cx: &mut Context<Self>) {
        let mut change = self.change_of(id);
        change.level = level.to_string();
        if level == LEVEL_PROJECT {
            change.scope.clone_from(&self.project);
        }
        self.moving = None;
        self.change(id.to_string(), change, cx);
    }

    /// Brings back the version before consolidation's last change, and
    /// the facts it merged into this one.
    fn undo_tidy(&mut self, id: &str, cx: &mut Context<Self>) {
        let (client, fact) = (self.client.clone(), id.to_string());
        let session = self.change_of(id).session;
        let merged = self
            .tidied
            .get(id)
            .map(|t| t.merged.clone())
            .unwrap_or_default();
        self.send(cx, id.to_string(), move || {
            let history = client.fact_history(&fact, &session)?;
            // only the routine's own change is undone, not a later one.
            let last = history.last().filter(|v| !v.by.routine.is_empty());
            let before = history.iter().rev().nth(1).and_then(|v| v.fact.updated);
            let (Some(_), Some(before)) = (last, before) else {
                return Ok(());
            };
            for other in &merged {
                let restore = FactChange {
                    forgotten: Some(false),
                    reason: "undo a merge".into(),
                    ..FactChange::default()
                };
                client.change_fact(other, &restore)?;
            }
            let change = FactChange {
                revert: Some(before),
                session,
                ..FactChange::default()
            };
            client.change_fact(&fact, &change).map(drop)
        });
    }

    fn decide(&mut self, id: &str, accept: bool, cx: &mut Context<Self>) {
        let (client, proposal) = (self.client.clone(), id.to_string());
        self.send(cx, id.to_string(), move || {
            client.decide_proposal(&proposal, accept)
        });
    }

    fn change(&mut self, id: String, change: FactChange, cx: &mut Context<Self>) {
        let client = self.client.clone();
        let fact = id.clone();
        self.send_result(cx, id, move || client.change_fact(&fact, &change).map(Some));
    }

    /// Runs a request off the main thread; the panel shows the fact as
    /// busy meanwhile and lists again after.
    fn send(
        &mut self,
        cx: &mut Context<Self>,
        id: String,
        request: impl FnOnce() -> Result<(), ev_client::Error> + Send + 'static,
    ) {
        self.send_result(cx, id, move || request().map(|()| None));
    }

    fn send_result(
        &mut self,
        cx: &mut Context<Self>,
        id: String,
        request: impl FnOnce() -> Result<Option<Fact>, ev_client::Error> + Send + 'static,
    ) {
        self.busy.insert(id.clone());
        let connection = self.connection;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { request() })
                .await;
            let _ = this.update(cx, |panel, cx| {
                let result = result.map(|fact| {
                    if panel.connection == connection
                        && let Some(fact) = fact
                    {
                        panel.reveal_saved(&fact);
                    }
                });
                panel.sent(connection, id, result, cx);
            });
        })
        .detach();
    }

    fn sent(
        &mut self,
        connection: u64,
        id: String,
        result: Result<(), ev_client::Error>,
        cx: &mut Context<Self>,
    ) {
        // an uncertain write to an old address must not settle a new edit.
        if connection != self.connection {
            return;
        }
        self.busy.remove(&id);
        let editing = self
            .editing
            .as_ref()
            .is_some_and(|e| e.saving && e.id == id);
        let forgot = self.forgetting.take_if(|f| f.id == id);
        match result {
            Ok(()) => {
                self.refusal.take_if(|r| r.id == id);
                if editing {
                    self.editing = None;
                }
                if let Some(fact) = forgot {
                    self.offer_undo(fact, cx);
                }
            }
            Err(err) => {
                if let Some(e) = self.editing.as_mut().filter(|_| editing) {
                    e.saving = false;
                }
                self.refusal = Some(Refusal {
                    id,
                    text: refused(&err),
                });
            }
        }
        self.refresh(cx);
        cx.notify();
    }
}

/// A server's refusal in the words a reader needs.
fn refused(err: &ev_client::Error) -> String {
    match err {
        ev_client::Error::Refused { text, .. } => cards::capitalize(text),
        other => format!("Could not reach the server: {other}"),
    }
}

/// A listing and the open proposals.
type Listing = (Option<MemoryList>, Vec<Proposal>);

/// Asks the server for the facts of a scope and the open proposals.
fn list(client: &Client, scope: &Scope) -> Result<Listing, ev_client::Error> {
    let list = match scope {
        Scope::Session(id) => client.session_memory(id)?,
        Scope::Project(key) => client.memory(LEVEL_PROJECT, key)?,
        Scope::Machine => client.memory(LEVEL_MACHINE, "")?,
    };
    let Some(list) = list else {
        return Ok((None, Vec::new()));
    };
    Ok((Some(list), client.proposals()?))
}

/// A session's rows: the facts it met, in the order it met them, each as
/// it is now, then its own facts that it did not meet in its log, such
/// as those a person added. Facts forgotten since are left out once the
/// server has answered.
pub fn session_rows(
    uses: &[MemoryUse],
    current: &HashMap<String, Fact>,
    order: &[String],
    session: &str,
    replaced: Option<&HashMap<String, String>>,
) -> Vec<Shown> {
    let mut rows: Vec<Shown> = Vec::new();
    let met: HashSet<&str> = uses.iter().map(|u| u.fact.id.as_str()).collect();
    for u in uses {
        let (fact, gone) = match (current.get(&u.fact.id), replaced) {
            (Some(f), _) => (f.clone(), Gone::No),
            (None, Some(replaced)) => match replaced.get(&u.fact.id) {
                Some(into) => (u.fact.clone(), Gone::Replaced(into.clone())),
                None => (u.fact.clone(), Gone::Forgotten),
            },
            // before the server answers, the log's version shows.
            (None, None) if u.fact.forgotten => (u.fact.clone(), Gone::Forgotten),
            (None, None) => (u.fact.clone(), Gone::No),
        };
        let mut row = Shown::new(fact, gone);
        row.written = u.written.map(|at| (at, u.action.clone()));
        row.recalled = u.recalled;
        rows.push(row);
    }
    for id in order {
        let Some(f) = current.get(id) else { continue };
        if f.level == LEVEL_SESSION && f.scope == session && !met.contains(id.as_str()) {
            rows.push(Shown::new(f.clone(), Gone::No));
        }
    }
    rows
}

/// A part of a panel, in the order it draws.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Part {
    Proposal(usize),
    Nothing,
    Row(usize),
    More(usize),
    Group(usize),
    GroupControls(usize, usize),
    Undo,
    Error,
    Add,
}

impl Part {
    /// What the part shows, for telling which parts a change moved.
    fn key<'a>(&self, panel: &'a MemoryPanel) -> (&Self, Option<&'a str>) {
        let id = match self {
            Part::Proposal(i) => panel.proposals.get(*i).map(|p| p.id.as_str()),
            Part::Row(i) => panel.rows.get(*i).map(|r| r.fact.id.as_str()),
            _ => None,
        };
        (self, id)
    }
}

impl MemoryPanel {
    /// What the panel draws, in order.
    fn parts(&self) -> Vec<Part> {
        #[cfg(test)]
        self.render_row_visits.set(0);
        let mut parts: Vec<Part> = (0..self.proposals.len()).map(Part::Proposal).collect();
        let shown = &self.rows;
        if shown.is_empty() && self.current.is_some() {
            parts.push(Part::Nothing);
        }
        if matches!(self.scope, Scope::Session(_)) {
            let revealed = self.revealed_positions();
            for (ix, group) in self.groups.iter().enumerate() {
                parts.push(Part::Group(ix));
                let feedback = revealed.get(&ix);
                let open = self
                    .reveals
                    .get(&group.key)
                    .map_or(matches!(group.key, GroupKey::Project(_)), |r| r.open)
                    || feedback.is_some_and(|r| r.protected);
                if !open {
                    continue;
                }
                let limit = self.group_limit(&group.key);
                let prefix = limit.min(group.rows.len());
                let exceptions = feedback.map_or(&[][..], |r| r.positions.as_slice());
                let tail = exceptions
                    .iter()
                    .copied()
                    .filter(|&position| position >= prefix);
                let mut visible = prefix;
                parts.extend(group.rows[..prefix].iter().copied().map(|row| {
                    #[cfg(test)]
                    self.render_row_visits.set(self.render_row_visits.get() + 1);
                    Part::Row(row)
                }));
                for position in tail {
                    #[cfg(test)]
                    self.render_row_visits.set(self.render_row_visits.get() + 1);
                    parts.push(Part::Row(group.rows[position]));
                    visible += 1;
                }
                let hidden = group.rows.len() - visible;
                if hidden > 0 || limit > GROUP_SHOWN {
                    parts.push(Part::GroupControls(ix, hidden));
                }
            }
        } else {
            let limit = if self.all { usize::MAX } else { SHOWN };
            parts.extend((0..shown.len().min(limit)).map(Part::Row));
            if shown.len() > limit {
                parts.push(Part::More(shown.len() - limit));
            }
        }
        if self.undo.is_some() {
            parts.push(Part::Undo);
        }
        if self.error.is_some() {
            parts.push(Part::Error);
        }
        if self.current.is_some() {
            parts.push(Part::Add);
        }
        parts
    }

    fn part(&self, part: &Part, now: Time, view: &Entity<Self>) -> AnyElement {
        match part {
            Part::Proposal(i) => self.proposal(&self.proposals[*i], view),
            Part::Nothing => note(match self.scope {
                Scope::Session(_) => "This session used no memory yet.",
                _ => "Nothing remembered yet.",
            }),
            Part::Row(i) => self.row(&self.rows[*i], now, view),
            Part::More(hidden) => more_row(*hidden, view),
            Part::Group(ix) => self.group_header(*ix, view).into_any_element(),
            Part::GroupControls(ix, hidden) => {
                self.group_controls(*ix, *hidden, view).into_any_element()
            }
            Part::Undo => self
                .undo
                .as_ref()
                .map_or_else(|| div().into_any_element(), |u| undo_row(&u.fact, view)),
            Part::Error => div()
                .text_xs()
                .text_color(theme::danger())
                .children(self.error.clone())
                .into_any_element(),
            Part::Add => self.add_row(view),
        }
    }

    fn group_header(&self, ix: usize, view: &Entity<Self>) -> gpui::Stateful<Div> {
        let group = &self.groups[ix];
        let key = group.key.clone();
        let open = self.group_open(group);
        let selector = key.id("group");
        let view = view.clone();
        sidebar_control(selector.clone())
            .debug_selector(move || selector.clone())
            .h(px(24.))
            .mt_1()
            .flex()
            .items_center()
            .gap_1()
            .text_xs()
            .text_color(theme::muted())
            .on_click(move |_, _, cx| {
                view.update(cx, |panel, cx| {
                    // never unmount a focused editor or hide its mutation feedback.
                    if panel.group_protected(&key) {
                        return;
                    }
                    panel.clear_saved(&key);
                    let reveal = panel
                        .reveals
                        .entry(key.clone())
                        .or_insert_with(|| GroupReveal::new(&key));
                    reveal.open = !reveal.open;
                    cx.notify();
                });
            })
            .child(icons::icon(Icon::chevron(open), 12., theme::faint()))
            .child(div().flex_1().min_w_0().truncate().child(match &group.key {
                GroupKey::Machine if !self.machine.is_empty() => {
                    format!("Machine · {}", self.machine)
                }
                _ => group.key.title(&self.scope),
            }))
            .child(
                div()
                    .flex_none()
                    .text_color(theme::faint())
                    .child(group.rows.len().to_string()),
            )
    }

    fn group_controls(&self, ix: usize, hidden: usize, view: &Entity<Self>) -> Div {
        let group = &self.groups[ix];
        let mut row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_3()
            .pl(px(20.))
            .text_xs();
        if hidden > 0 {
            let key = group.key.clone();
            let view = view.clone();
            let selector = key.id("more");
            row = row.child(
                sidebar_control(selector.clone())
                    .child(format!("Show {} more", hidden.min(GROUP_SHOWN)))
                    .debug_selector(move || selector.clone())
                    .h(px(22.))
                    .flex()
                    .items_center()
                    .on_click(move |_, _, cx| {
                        view.update(cx, |panel, cx| {
                            panel.show_more(&key);
                            cx.notify();
                        });
                    }),
            );
            row = row.child(
                div()
                    .text_color(theme::faint())
                    .child(format!("· {hidden} remaining")),
            );
        }
        if self.group_limit(&group.key) > GROUP_SHOWN {
            let key = group.key.clone();
            let view = view.clone();
            let selector = key.id("fewer");
            row = row.child(
                sidebar_control(selector.clone())
                    .child("Show fewer")
                    .debug_selector(move || selector.clone())
                    .h(px(22.))
                    .flex()
                    .items_center()
                    .on_click(move |_, _, cx| {
                        view.update(cx, |panel, cx| {
                            panel.clear_saved(&key);
                            if let Some(reveal) = panel.reveals.get_mut(&key) {
                                reveal.limit = GROUP_SHOWN;
                            }
                            cx.notify();
                        });
                    }),
            );
        }
        row
    }

    /// Focuses the editor that asked for it.
    fn take_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(editing) = self.editing.as_mut()
            && std::mem::take(&mut editing.take_focus)
        {
            gpui::Focusable::focus_handle(editing.editor.read(cx), cx).focus(window);
        }
    }
}

impl Render for MemoryPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        self.take_focus(window, cx);
        let view = cx.entity();
        let now = chrono::Utc::now().fixed_offset();
        let parts = self.parts();
        div()
            .flex()
            .flex_col()
            .gap_1()
            .when(self.uncertain_writes, |panel| {
                panel.child(div()
                    .debug_selector(|| "memory-connection-warning".into())
                    .text_xs()
                    .text_color(theme::danger())
                    .child("The machine connection changed while memory edits were in flight. Check whether they applied before trying again."))
            })
            .children(parts.iter().map(|part| self.part(part, now, &view)))
    }
}

impl MemoryPanel {
    fn row(&self, row: &Shown, now: Time, view: &Entity<Self>) -> AnyElement {
        let f = &row.fact;
        let editing = self.editing.as_ref().filter(|e| e.id == f.id);
        let busy = self.busy.contains(&f.id);
        let group = format!("fact-{}", f.id);
        let gone = row.gone != Gone::No;
        let text: AnyElement = match editing {
            Some(e) => editor_box(&e.editor, e.saving).into_any_element(),
            None => self.text(row, gone, view),
        };
        let head = div()
            .flex()
            .items_start()
            .gap_2()
            .when(!matches!(self.scope, Scope::Session(_)), |head| {
                head.child(cards::level_chip(&f.level).mt(px(2.)))
            })
            .child(text);
        // the actions follow the words, so they stay near the text on a
        // wide page.
        let meta = div()
            .min_w_0()
            .flex()
            .flex_wrap()
            .items_center()
            .min_h(px(20.))
            .child(self.meta(row, now, view))
            .when(editing.is_none() && !gone, |d| {
                let hovered = self.hovered.as_deref() == Some(f.id.as_str());
                d.child(Self::actions(f, &group, hovered, view).ml_1p5())
            });
        let (hover, id) = (view.clone(), f.id.clone());
        let mut row_el = div()
            .id(ElementId::Name(group.clone().into()))
            .debug_selector({
                let group = group.clone();
                move || group.clone()
            })
            .when(matches!(self.scope, Scope::Session(_)), |row| {
                row.pl(px(20.))
            })
            .on_hover(move |inside, _, cx| {
                hover.update(cx, |p, cx| p.hover(&id, *inside, cx));
            })
            .group(group)
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_0p5()
            .py_1()
            .when(busy, |d| d.opacity(0.6))
            .child(head)
            .children(self.refusal_of(&f.id))
            .child(meta);
        if self.moving.as_deref() == Some(f.id.as_str()) {
            row_el = row_el.child(self.move_choices(f, view));
        }
        row_el.into_any_element()
    }

    /// A fact's words as inline Markdown: faint once gone, a click to edit
    /// otherwise; in a session's panel, a long fact shows three lines
    /// until the reader asks for more.
    fn text(&self, row: &Shown, gone: bool, view: &Entity<Self>) -> AnyElement {
        let f = &row.fact;
        let clamp = matches!(self.scope, Scope::Session(_))
            && f.text.chars().count() > CLAMP_CHARS
            && !self.expanded.contains(&f.id);
        let shown = if clamp {
            row.inline.cut(CLAMP_CHARS)
        } else {
            row.inline.clone()
        };
        let words = div().w_full().child(crate::markdown::render_text(&shown));
        let body: AnyElement = if gone {
            div()
                .text_color(theme::faint())
                .child(words)
                .into_any_element()
        } else {
            let (view, id, seed) = (view.clone(), f.id.clone(), f.text.clone());
            clickable(ElementId::Name(format!("fact-text-{}", f.id).into()))
                .px_1()
                .mx(px(-4.))
                .rounded(px(4.))
                .cursor_text()
                .text_color(theme::text())
                .hover(|t| t.bg(theme::hover()))
                .on_click(move |_, _, cx| {
                    let (id, seed) = (id.clone(), seed.clone());
                    view.update(cx, |p, cx| p.start_edit(id, &seed, cx));
                })
                .child(words)
                .into_any_element()
        };
        let mut column = div().flex_1().min_w_0().flex().flex_col().child(body);
        if clamp {
            let (view, id) = (view.clone(), f.id.clone());
            column = column.child(link(format!("more-{}", f.id), "more").text_xs().on_click(
                move |_, _, cx| {
                    let id = id.clone();
                    view.update(cx, |p, cx| {
                        p.expanded.insert(id);
                        cx.notify();
                    });
                },
            ));
        }
        column.into_any_element()
    }

    /// Notes whether the pointer is over the fact's row.
    fn hover(&mut self, id: &str, inside: bool, cx: &mut Context<Self>) {
        let hovered = if inside {
            Some(id.to_string())
        } else {
            self.hovered.take().filter(|h| h != id)
        };
        if hovered != self.hovered {
            self.hovered = hovered;
            cx.notify();
        }
    }

    /// Pin, move, and forget: quiet icons that show under the pointer,
    /// and the pin of a pinned fact always. Rows away from the pointer
    /// keep only the room the hidden icons take.
    fn actions(f: &Fact, group: &str, hovered: bool, view: &Entity<Self>) -> Div {
        let row = div().flex_none().flex().items_center();
        let pin = Self::pin_button(f, view);
        if !hovered {
            let room = div().flex_none().size(px(20.));
            return row
                .when(f.pinned, |d| d.child(pin))
                .child(room.w(px(if f.pinned { 40. } else { 60. })));
        }
        let hidden = |d: gpui::Stateful<Div>| {
            d.opacity(0.)
                .group_hover(group.to_string(), |s| s.opacity(1.))
        };
        let (mover, forget) = (view.clone(), view.clone());
        let (b, c) = (f.id.clone(), f.id.clone());
        row.child(if f.pinned { pin } else { hidden(pin) })
            .child(hidden(
                action_button("move", &f.id, Icon::ArrowUpRight, theme::faint()).on_click(
                    move |_, _, cx| {
                        let id = b.clone();
                        mover.update(cx, |p, cx| {
                            p.moving = (p.moving.as_deref() != Some(id.as_str())).then_some(id);
                            cx.notify();
                        });
                    },
                ),
            ))
            .child(hidden(
                action_button("forget", &f.id, Icon::X, theme::faint())
                    .on_click(move |_, _, cx| forget.update(cx, |p, cx| p.forget(&c, cx))),
            ))
    }

    fn pin_button(f: &Fact, view: &Entity<Self>) -> gpui::Stateful<Div> {
        let color = if f.pinned {
            theme::accent()
        } else {
            theme::faint()
        };
        let (view, id) = (view.clone(), f.id.clone());
        action_button("pin", &f.id, Icon::Pin, color)
            .on_click(move |_, _, cx| view.update(cx, |p, cx| p.toggle_pin(&id, cx)))
    }

    /// Where the fact comes from and when it changed: in a session, a
    /// link to where it was added or recalled; elsewhere, the session
    /// that added it, a person, or consolidation, with Undo for its
    /// changes.
    fn meta(&self, row: &Shown, now: Time, view: &Entity<Self>) -> Div {
        let f = &row.fact;
        let mut parts = div()
            .min_w_0()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x_1p5()
            .text_xs()
            .text_color(theme::faint());
        let (words, state) = provenance(row);
        let at = row.written.as_ref().map(|(at, _)| *at).or(row.recalled);
        if let (Some(words), Some((entry, item))) = (words, at) {
            let view = view.clone();
            parts = parts.child(
                link(format!("jump-{}", f.id), words).on_click(move |_, _, cx| {
                    view.update(cx, |_, cx| cx.emit(JumpTo(entry, item)));
                }),
            );
        } else if let Some(source) = self.source(f, view) {
            parts = parts.child(source);
        }
        if let Some(state) = state {
            return parts
                .child(div().child(state))
                .children(self.recover(row, view));
        }
        if let Some(updated) = f.updated {
            parts = parts.child(div().child(theme::ago(updated, now)));
        }
        if let Some(reason) = self.tidied.get(&f.id).map(|t| &t.reason) {
            let (view, id) = (view.clone(), f.id.clone());
            parts = parts
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .child(format!("Tidied: {reason}")),
                )
                .child(
                    link(format!("untidy-{}", f.id), "Undo")
                        .on_click(move |_, _, cx| view.update(cx, |p, cx| p.undo_tidy(&id, cx))),
                );
        }
        parts
    }

    /// The way back for a fact the session met that is gone: Undo of the
    /// merge that replaced it, or Restore of a forgotten one.
    fn recover(&self, row: &Shown, view: &Entity<Self>) -> Option<AnyElement> {
        let (view, id) = (view.clone(), row.fact.id.clone());
        match &row.gone {
            Gone::Replaced(into) if self.tidied.contains_key(into) => {
                let into = into.clone();
                Some(
                    link(format!("unmerge-{id}"), "Undo")
                        .on_click(move |_, _, cx| view.update(cx, |p, cx| p.undo_tidy(&into, cx)))
                        .into_any_element(),
                )
            }
            Gone::Forgotten => Some(
                link(format!("restore-{id}"), "Restore")
                    .on_click(move |_, _, cx| view.update(cx, |p, cx| p.restore(&id, cx)))
                    .into_any_element(),
            ),
            _ => None,
        }
    }

    /// Who added a fact, a link to the session when a model did.
    fn source(&self, f: &Fact, view: &Entity<Self>) -> Option<AnyElement> {
        let s = &f.source;
        if !s.session.is_empty() && !matches!(&self.scope, Scope::Session(id) if *id == s.session) {
            let open = OpenSource {
                machine: s.machine.clone(),
                session: s.session.clone(),
            };
            let view = view.clone();
            let short: String = s.session.chars().take(8).collect();
            return Some(
                link(format!("source-{}", f.id), format!("From session {short}"))
                    .on_click(move |_, _, cx| {
                        let open = open.clone();
                        view.update(cx, |_, cx| cx.emit(open));
                    })
                    .into_any_element(),
            );
        }
        let who = match () {
            () if !s.routine.is_empty() => "By consolidation",
            () if !s.client.is_empty() => "By a person",
            () => return None,
        };
        Some(div().child(who).into_any_element())
    }

    /// The levels a fact may move to.
    fn move_choices(&self, f: &Fact, view: &Entity<Self>) -> Div {
        let mut levels = vec![LEVEL_MACHINE];
        if !self.project.is_empty() || matches!(self.scope, Scope::Project(_)) {
            levels.insert(0, LEVEL_PROJECT);
        }
        if let Scope::Session(_) = self.scope {
            levels.push(LEVEL_SESSION);
        }
        let mut row = div()
            .flex()
            .items_center()
            .gap_1()
            .text_xs()
            .text_color(theme::faint())
            .child("Move to");
        for level in levels.into_iter().filter(|l| *l != f.level) {
            let (view, id) = (view.clone(), f.id.clone());
            row = row.child(
                clickable(ElementId::Name(format!("move-{}-{level}", f.id).into()))
                    .rounded(px(4.))
                    .hover(|c| c.opacity(0.8))
                    .on_click(move |_, _, cx| view.update(cx, |p, cx| p.move_to(&id, level, cx)))
                    .child(cards::level_chip(level).text_color(theme::muted())),
            );
        }
        row
    }

    /// A proposal of consolidation as a calm card: what it would do, why,
    /// and Accept or Reject.
    fn proposal(&self, p: &Proposal, view: &Entity<Self>) -> AnyElement {
        let what = match p.kind.as_str() {
            "promote" => format!("Move to {}", p.level),
            _ => "Forget".to_string(),
        };
        let busy = self.busy.contains(&p.id);
        let button = |label: &'static str, accept: bool| {
            let (view, id) = (view.clone(), p.id.clone());
            clickable(ElementId::Name(format!("decide-{}-{accept}", p.id).into()))
                .px_2()
                .h(px(22.))
                .flex()
                .items_center()
                .rounded(px(5.))
                .text_xs()
                .when(accept, |b| b.bg(theme::hover()).text_color(theme::text()))
                .when(!accept, |b| b.text_color(theme::muted()))
                .hover(|b| b.bg(theme::selected()))
                .on_click(move |_, _, cx| {
                    view.update(cx, |panel, cx| panel.decide(&id, accept, cx));
                })
                .child(label)
        };
        div()
            .p_2()
            .rounded(px(8.))
            .bg(theme::raised())
            .border_1()
            .border_color(theme::border())
            .when(busy, |d| d.opacity(0.6))
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .text_xs()
                    .text_color(theme::faint())
                    .font_weight(FontWeight::MEDIUM)
                    .child(format!("Suggested: {what}")),
            )
            .child(
                div()
                    .text_color(theme::text())
                    .child(crate::markdown::render_text(&crate::markdown::inline(
                        &p.text,
                    ))),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme::muted())
                    .child(p.reason.clone()),
            )
            .child(
                div()
                    .pt_0p5()
                    .flex()
                    .gap_1()
                    .child(button("Accept", true))
                    .child(button("Reject", false)),
            )
            .children(self.refusal_of(&p.id))
            .into_any_element()
    }

    /// A faint row that writes a new fact at the panel's level.
    fn add_row(&self, view: &Entity<Self>) -> AnyElement {
        if let Some(e) = self.editing.as_ref().filter(|e| e.id.is_empty()) {
            let head = div()
                .flex()
                .items_start()
                .gap_2()
                .child(cards::level_chip(self.scope.level()).mt(px(2.)))
                .child(editor_box(&e.editor, e.saving));
            return div()
                .flex()
                .flex_col()
                .gap_0p5()
                .child(head)
                .children(self.refusal_of(""))
                .into_any_element();
        }
        let view = view.clone();
        clickable("fact-add")
            .flex()
            .items_center()
            .gap_1p5()
            .h(px(22.))
            .px_1()
            .mx(px(-4.))
            .rounded(px(4.))
            .text_xs()
            .text_color(theme::faint())
            .hover(|r| r.bg(theme::hover()).text_color(theme::muted()))
            .on_click(move |_, _, cx| view.update(cx, |p, cx| p.start_edit(String::new(), "", cx)))
            .child(icons::icon(Icon::Plus, 11., theme::faint()))
            .child("Remember something")
            .into_any_element()
    }
}

impl MemoryPanel {
    /// Why the server refused the last change of the fact `id`, or of a
    /// new fact when `id` is empty.
    fn refusal_of(&self, id: &str) -> Option<Div> {
        let refusal = self.refusal.as_ref().filter(|r| r.id == id)?;
        Some(
            div()
                .text_xs()
                .text_color(theme::danger())
                .debug_selector(|| "memory-refusal".into())
                .child(refusal.text.clone()),
        )
    }
}

fn note(text: &'static str) -> AnyElement {
    div()
        .text_xs()
        .text_color(theme::faint())
        .child(text)
        .into_any_element()
}

/// A small link in a row's second line.
fn link(id: String, text: impl Into<gpui::SharedString>) -> gpui::Stateful<Div> {
    clickable(ElementId::Name(id.into()))
        .flex_none()
        .text_color(theme::muted())
        .hover(|l| l.text_color(theme::link()))
        .child(text.into())
}

/// The editor of a fact, in a soft box.
fn editor_box(editor: &Entity<Editor>, saving: bool) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .px_1p5()
        .py_0p5()
        .rounded(px(5.))
        .bg(theme::raised())
        .border_1()
        .border_color(theme::border())
        .text_color(theme::text())
        .when(saving, |d| d.opacity(0.6))
        .debug_selector(|| "memory-editing".into())
        .child(editor.clone())
}

// these controls participate in native keyboard focus; clickable cards swallow
// mouse-down before GPUI's automatic focus handler.
fn sidebar_control(id: String) -> gpui::Stateful<Div> {
    div()
        .id(ElementId::Name(id.into()))
        .focusable()
        .tab_index(0)
        .cursor_pointer()
        .text_color(theme::muted())
        .hover(|s| s.text_color(theme::link()))
        .focus(|s| s.bg(theme::hover()))
        .on_key_down(|event, window, cx| {
            let modifiers = event.keystroke.modifiers;
            if event.keystroke.key == "tab"
                && !modifiers.platform
                && !modifiers.control
                && !modifiers.alt
            {
                if modifiers.shift {
                    window.focus_prev();
                } else {
                    window.focus_next();
                }
                cx.stop_propagation();
            }
        })
}

/// A quiet row that shows the facts past the first `SHOWN`.
fn more_row(hidden: usize, view: &Entity<MemoryPanel>) -> AnyElement {
    let view = view.clone();
    clickable("fact-more")
        .h(px(22.))
        .flex()
        .items_center()
        .text_xs()
        .text_color(theme::muted())
        .hover(|r| r.text_color(theme::link()))
        .on_click(move |_, _, cx| {
            view.update(cx, |p, cx| {
                p.all = true;
                cx.notify();
            });
        })
        .child(format!("Show {hidden} more"))
        .into_any_element()
}

/// The fact just forgotten, with Undo.
fn undo_row(fact: &Fact, view: &Entity<MemoryPanel>) -> AnyElement {
    let view = view.clone();
    div()
        .flex()
        .items_center()
        .gap_2()
        .py_0p5()
        .text_xs()
        .text_color(theme::faint())
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(format!("Forgot \u{201c}{}\u{201d}", fact.text)),
        )
        .child(
            clickable("fact-undo")
                .flex()
                .items_center()
                .gap_1()
                .text_color(theme::muted())
                .hover(|l| l.text_color(theme::link()))
                .on_click(move |_, _, cx| view.update(cx, MemoryPanel::undo_forget))
                .child(icons::icon(Icon::Undo, 11., theme::muted()))
                .child("Undo"),
        )
        .into_any_element()
}

/// A project's memory as a page of its own, in place of a session: what
/// every session in a checkout of the project starts with. Its list
/// draws only the facts in view.
pub struct ProjectMemory {
    pub key: String,
    panel: Entity<MemoryPanel>,
    /// The panel's parts as the list last counted them, by what each
    /// shows.
    parts: Vec<(Part, Option<String>)>,
    list: ListState,
    _events: [Subscription; 2],
}

impl EventEmitter<OpenSource> for ProjectMemory {}

impl ProjectMemory {
    pub fn new(client: Client, key: String, cx: &mut Context<Self>) -> Self {
        let panel = cx.new(|cx| {
            let mut panel = MemoryPanel::new(client, Scope::Project(key.clone()), cx);
            panel.project.clone_from(&key);
            panel
        });
        Self::with_panel(key, panel, cx)
    }

    fn with_panel(key: String, panel: Entity<MemoryPanel>, cx: &mut Context<Self>) -> Self {
        let events = [
            cx.subscribe(&panel, |_, _, open: &OpenSource, cx| cx.emit(open.clone())),
            cx.observe(&panel, |page, _, cx| {
                page.sync(cx);
                cx.notify();
            }),
        ];
        let mut page = Self {
            key,
            panel,
            parts: Vec::new(),
            list: ListState::new(1, ListAlignment::Top, px(400.)),
            _events: events,
        };
        page.sync(cx);
        page
    }

    /// Has the list measure again the parts that changed, after the
    /// description.
    fn sync(&mut self, cx: &mut Context<Self>) {
        let panel = self.panel.read(cx);
        let parts: Vec<(Part, Option<String>)> = panel
            .parts()
            .into_iter()
            .map(|part| {
                let id = part.key(panel).1.map(str::to_string);
                (part, id)
            })
            .collect();
        let old = &self.parts;
        let prefix = old.iter().zip(&parts).take_while(|(a, b)| a == b).count();
        let room = old.len().min(parts.len()) - prefix;
        let suffix = old
            .iter()
            .rev()
            .zip(parts.iter().rev())
            .take(room)
            .take_while(|(a, b)| a == b)
            .count();
        if prefix + suffix != old.len() || old.len() != parts.len() {
            let range = 1 + prefix..1 + old.len() - suffix;
            self.list.splice(range, parts.len() - prefix - suffix);
        }
        self.parts = parts;
    }

    /// The list's item `ix`: the description, then the panel's parts, in
    /// the page's centered column.
    fn item(&mut self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let column = div()
            .w_full()
            .max_w(px(theme::MEASURE))
            .mx_auto()
            .flex()
            .flex_col();
        let column = if ix == 0 {
            column.child(div().text_sm().text_color(theme::faint()).child(format!(
                "Facts every session in {} starts with, on every machine.",
                self.key
            )))
        } else {
            let view = self.panel.clone();
            let now = chrono::Utc::now().fixed_offset();
            let panel = self.panel.read(cx);
            let part = self.parts.get(ix - 1).map_or_else(
                || div().into_any_element(),
                |(part, _)| panel.part(part, now, &view),
            );
            // the gaps of the column the parts once stacked in.
            column
                .pt(px(if ix == 1 { 12. } else { 4. }))
                .text_sm()
                .child(part)
        };
        // the list lays its items out apart from the window's text style,
        // and its own padding would not scroll.
        div()
            .w_full()
            .px_8()
            .when(ix == 0, Styled::pt_8)
            .when(ix == self.parts.len(), Styled::pb_12)
            .font_family(theme::SANS)
            .text_color(theme::text())
            .child(column)
            .into_any_element()
    }
}

impl Render for ProjectMemory {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.panel
            .update(cx, |panel, cx| panel.take_focus(window, cx));
        let page = cx.entity().downgrade();
        let items = gpui::list(self.list.clone(), move |ix, _, cx| {
            page.update(cx, |page, cx| page.item(ix, cx))
                .unwrap_or_else(|_| div().into_any_element())
        })
        .with_sizing_behavior(gpui::ListSizingBehavior::Auto)
        .size_full();
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::ground())
            .child(
                cards::window_bar("memory-bar", cx)
                    .gap_2()
                    .text_sm()
                    .child(icons::icon(Icon::Bookmark, 13., theme::faint()))
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .debug_selector(|| "page-title".into())
                            .child(crate::root::project_name(&self.key)),
                    )
                    .child(div().text_color(theme::faint()).child("Memory")),
            )
            .child(
                div()
                    .id("memory-page")
                    .flex_1()
                    .min_h_0()
                    .border_t_1()
                    .border_color(theme::border())
                    .child(items),
            )
    }
}

/// A quiet icon button of a fact's row.
fn action_button(name: &str, id: &str, icon: Icon, color: gpui::Rgba) -> gpui::Stateful<Div> {
    clickable(ElementId::Name(format!("{name}-{id}").into()))
        .size(px(20.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .hover(|b| b.bg(theme::hover()))
        .child(icons::icon(icon, 12., color))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn reconnect_preserves_the_memory_draft_and_control_identity(cx: &mut gpui::TestAppContext) {
        let panel = cx.new(|cx| {
            let mut panel =
                MemoryPanel::detached(crate::bench_client(), Scope::Session("s".into()));
            panel.start_edit(String::new(), "kept draft", cx);
            panel.watching = Some(Task::ready(()));
            panel
        });
        panel.update(cx, |panel, cx| {
            let editor = panel.editing.as_ref().unwrap().editor.clone();
            let id = panel.client.id().to_owned();
            let replacement = Client::new(
                ev_client::Endpoint::Socket("/nonexistent/new/s".into()),
                "discovery",
            );
            panel.refresh_client(&replacement, cx);
            assert_eq!(panel.client.endpoint(), replacement.endpoint());
            assert_eq!(panel.client.id(), id);
            assert!(panel.watching.is_none());
            assert_eq!(panel.editing.as_ref().unwrap().editor, editor);
            assert_eq!(editor.read(cx).text(), "kept draft");
        });
    }

    #[gpui::test]
    fn reconnect_does_not_let_old_memory_mutations_close_the_draft(cx: &mut gpui::TestAppContext) {
        let panel = cx.new(|cx| {
            let mut panel =
                MemoryPanel::detached(crate::bench_client(), Scope::Session("s".into()));
            panel.start_edit(String::new(), "kept draft", cx);
            panel
        });
        panel.update(cx, |panel, cx| {
            panel.editing.as_mut().unwrap().saving = true;
            panel.send(cx, String::new(), || Ok(()));
            let replacement = Client::new(
                ev_client::Endpoint::Socket("/nonexistent/new/s".into()),
                "discovery",
            );
            panel.refresh_client(&replacement, cx);
        });
        cx.run_until_parked();
        panel.read_with(cx, |panel, cx| {
            let editing = panel
                .editing
                .as_ref()
                .expect("the old success must not discard the memory draft");
            assert!(!editing.saving);
            assert_eq!(editing.editor.read(cx).text(), "kept draft");
            assert!(panel.busy.is_empty());
            assert!(panel.uncertain_writes);
        });
    }

    fn fact(id: &str, level: &str, text: &str) -> Fact {
        Fact {
            id: id.into(),
            level: level.into(),
            scope: if level == LEVEL_SESSION {
                "s".into()
            } else {
                String::new()
            },
            text: text.into(),
            ..Fact::default()
        }
    }

    fn used(id: &str, level: &str, text: &str, recalled: bool, action: &str) -> MemoryUse {
        MemoryUse {
            fact: fact(id, level, text),
            recalled: recalled.then_some((0, 1)),
            written: (!action.is_empty()).then_some((0, 4)),
            action: action.into(),
        }
    }

    #[test]
    fn a_session_shows_what_it_met_as_it_is_now_then_its_own() {
        let uses = vec![
            used("m1", LEVEL_PROJECT, "old text", true, ""),
            used("m2", LEVEL_MACHINE, "forgotten since", false, "add"),
            used("m5", LEVEL_PROJECT, "merged away", true, ""),
        ];
        // before the server answers, the log's versions show as kept.
        let rows = session_rows(&uses, &HashMap::new(), &[], "s", None);
        assert!(rows.iter().all(|r| r.gone == Gone::No));
        let current: HashMap<_, _> = [
            ("m1".to_string(), fact("m1", LEVEL_PROJECT, "new `text`")),
            (
                "m3".to_string(),
                fact("m3", LEVEL_SESSION, "added by a person"),
            ),
            ("m4".to_string(), fact("m4", LEVEL_MACHINE, "never met")),
        ]
        .into();
        let order = ["m4", "m3", "m1"].map(String::from);
        let replaced: HashMap<_, _> = [("m5".to_string(), "m1".to_string())].into();
        let rows = session_rows(&uses, &current, &order, "s", Some(&replaced));
        let texts: Vec<_> = rows.iter().map(|r| r.inline.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "new text",
                "forgotten since",
                "merged away",
                "added by a person"
            ]
        );
        let gone: Vec<_> = rows.iter().map(|r| r.gone.clone()).collect();
        assert_eq!(
            gone,
            [
                Gone::No,
                Gone::Forgotten,
                Gone::Replaced("m1".into()),
                Gone::No
            ]
        );
    }

    #[test]
    fn provenance_says_where_the_session_met_a_fact_and_what_became_of_it() {
        let row = |action: &str, recalled: bool, gone: Gone| {
            let mut row = Shown::new(fact("m1", LEVEL_PROJECT, "x"), gone);
            row.written = (!action.is_empty()).then(|| ((0, 4), action.to_string()));
            row.recalled = recalled.then_some((0, 1));
            row
        };
        for (shown, want) in [
            (
                row("add", false, Gone::No),
                (Some("Added in this session"), None),
            ),
            (
                row("update", true, Gone::No),
                (Some("Updated in this session"), None),
            ),
            (
                row("", true, Gone::No),
                (Some("Recalled in this session"), None),
            ),
            (row("", false, Gone::No), (None, None)),
            (
                row("add", false, Gone::Replaced("m2".into())),
                (
                    Some("Added in this session"),
                    Some("Replaced by consolidation"),
                ),
            ),
            (
                row("", true, Gone::Forgotten),
                (Some("Recalled in this session"), Some("Forgotten since")),
            ),
            (
                row("forget", false, Gone::Forgotten),
                (Some("Forgotten in this session"), None),
            ),
        ] {
            assert_eq!(provenance(&shown), want, "{shown:?}");
        }
    }

    /// Answers a panel's requests as a server whose memory refuses every
    /// change as too similar to another fact; hands over each POST.
    fn refusing_server() -> (Client, std::sync::mpsc::Receiver<String>) {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let client = Client::new(
            ev_client::Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
            "test",
        );
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for socket in listener.incoming() {
                let mut socket = socket.unwrap();
                let mut reader = BufReader::new(socket.try_clone().unwrap());
                let mut request = String::new();
                reader.read_line(&mut request).unwrap();
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" || line.is_empty() {
                        break;
                    }
                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = v.trim().parse().unwrap();
                    }
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                let (status, answer) = if request.starts_with("GET /v1/memory/proposals") {
                    (200, r#"{"proposals":[]}"#)
                } else if request.starts_with("GET /v1/memory?") {
                    (
                        200,
                        r#"{"seq":1,"facts":[
                            {"id":"m1","level":"project","scope":"github.com/x/y","text":"Tests run with make test."},
                            {"id":"m2","level":"project","scope":"github.com/x/y","text":"The build runs with make build."}]}"#,
                    )
                } else if request.starts_with("POST ") {
                    let _ = tx.send(request.clone());
                    (
                        409,
                        r#"{"error":"a similar project fact exists, m2","code":"similar"}"#,
                    )
                } else {
                    (404, r#"{"error":"not found","code":"not_found"}"#)
                };
                write!(
                    socket,
                    "HTTP/1.1 {status} Test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                    answer.len()
                )
                .unwrap();
            }
        });
        (client, rx)
    }

    #[gpui::test]
    fn rebinding_keeps_drafts_and_ignores_old_write_completions(cx: &mut gpui::TestAppContext) {
        let panel = cx.new(|_| MemoryPanel::detached(crate::bench_client(), Scope::Machine));
        panel.update(cx, |panel, cx| {
            panel.start_edit("m1".into(), "draft to keep", cx);
            panel.editing.as_mut().unwrap().saving = true;
            panel.busy.insert("m1".into());
            panel.forgetting = Some(fact("m1", LEVEL_MACHINE, "old fact"));
            let old_connection = panel.connection;
            let new = Client::new(ev_client::Endpoint::Socket("/new-server".into()), "test");
            panel.set_client(new.clone(), cx);
            assert_eq!(panel.client.endpoint(), new.endpoint());
            assert!(panel.busy.is_empty());
            assert!(panel.forgetting.is_none());
            assert!(panel.undo.is_none());
            let editing = panel.editing.as_ref().unwrap();
            assert!(!editing.saving);
            assert_eq!(editing.editor.read(cx).text(), "draft to keep");
            assert!(panel.uncertain_writes);
            // a later edit of the same fact must not be settled by the old write.
            panel.busy.insert("m1".into());
            panel.editing.as_mut().unwrap().saving = true;
            panel.sent(old_connection, "m1".into(), Ok(()), cx);
            assert!(panel.busy.contains("m1"));
            assert!(panel.editing.as_ref().unwrap().saving);
            panel.sent(
                old_connection,
                "m1".into(),
                Err(ev_client::Error::Invalid("old refusal".into())),
                cx,
            );
            assert!(panel.refusal.is_none());
            assert!(panel.uncertain_writes);
        });
    }

    #[gpui::test]
    fn uncertain_writes_warning_survives_missing_fact_and_proposal_rows(
        cx: &mut gpui::TestAppContext,
    ) {
        let (panel, cx) = cx.add_window_view(|_, cx| {
            let mut panel = MemoryPanel::detached(crate::bench_client(), Scope::Machine);
            panel
                .busy
                .extend(["forgotten-fact".into(), "accepted-proposal".into()]);
            panel.set_client(
                Client::new(ev_client::Endpoint::Socket("/new-server".into()), "test"),
                cx,
            );
            panel
        });
        cx.run_until_parked();
        panel.read_with(cx, |panel, _| {
            assert_eq!(panel.rows.len(), 0);
            assert_eq!(panel.proposals.len(), 0);
            assert!(panel.busy.is_empty());
            assert!(panel.uncertain_writes);
        });
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear();
        });
        assert!(cx.debug_bounds("memory-connection-warning").is_some());
    }

    /// Enter on a fact's editor, through the window's keymap, sends the
    /// change; a refusal keeps the editor and says why beside the fact,
    /// past the listing that follows every change.
    #[gpui::test]
    fn a_refused_edit_keeps_the_editor_and_says_why(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| cx.bind_keys(crate::editor::bindings()));
        let (client, posts) = refusing_server();
        let key = "github.com/x/y".to_string();
        let (page, cx) = cx.add_window_view(|_, cx| {
            let panel = cx.new(|cx| {
                let mut panel = MemoryPanel::detached(client, Scope::Project(key.clone()));
                panel.project.clone_from(&key);
                // no store to follow in a test.
                panel.watching = Some(Task::ready(()));
                panel.refresh(cx);
                panel
            });
            ProjectMemory::with_panel(key.clone(), panel, cx)
        });
        cx.simulate_resize(gpui::size(px(1000.), px(700.)));
        let settle = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            cx.executor().advance_clock(SETTLE);
            cx.run_until_parked();
        };
        settle(cx);
        let panel = page.read_with(cx, |page, _| page.panel.clone());
        panel.update(cx, |p, cx| {
            assert_eq!(p.rows.len(), 2, "the server listed the facts");
            p.start_edit("m1".into(), "Tests run with make test.", cx);
        });
        cx.run_until_parked();
        let editor = panel.read_with(cx, |p, _| p.editing.as_ref().unwrap().editor.clone());
        editor.update(cx, |e, cx| {
            e.set_text("The build runs with make build always.", cx);
        });
        cx.simulate_keystrokes("enter");
        settle(cx);
        let post = posts.try_recv().expect("Enter sent the change");
        assert!(post.starts_with("POST /v1/memory/facts/m1 "), "{post}");
        panel.read_with(cx, |p, cx| {
            let editing = p.editing.as_ref().expect("the editor stays open");
            assert!(!editing.saving);
            assert_eq!(
                editing.editor.read(cx).text(),
                "The build runs with make build always."
            );
        });
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear();
        });
        let why = cx
            .debug_bounds("memory-refusal")
            .expect("the refusal shows");
        let fact = cx.debug_bounds("memory-editing").expect("the editor shows");
        assert!(why.top() >= fact.bottom() && why.top() - fact.bottom() < px(40.));
    }
}
