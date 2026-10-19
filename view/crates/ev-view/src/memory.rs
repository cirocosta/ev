//! Memory: the facts ev keeps for a session, a machine, and a project,
//! shown and edited in place. One panel serves the session's inspector,
//! the machine page, and a project's page; it redraws only itself when
//! facts change, and asks its server again only after a change.

use std::collections::{HashMap, HashSet};
use std::ops::ControlFlow;
use std::time::Duration;

use ev_client::{Client, FactChange, FactDraft, MemoryList, Proposal, Tidy};
use ev_protocol::{Fact, LEVEL_MACHINE, LEVEL_PROJECT, LEVEL_SESSION, MemoryUse, Time, Version};
use gpui::{
    AnyElement, AppContext as _, Context, Div, ElementId, Entity, EventEmitter, FontWeight,
    IntoElement, ParentElement, Render, Styled, Subscription, Task, Window, div, prelude::*, px,
};

use crate::cards::{self, clickable};
use crate::editor::{Editor, EditorEvent};
use crate::icons::{self, Icon};
use crate::theme;

#[cfg(feature = "perf")]
pub mod perf;

/// How many facts a panel draws before it offers to show the rest: a
/// page of 200 facts would take tens of milliseconds a frame.
const SHOWN: usize = 40;

/// A fact in a session's panel shows about three lines of the
/// inspector, cut at a word, until the reader asks for more.
const CLAMP_CHARS: usize = 90;

/// The start of inline text, cut at the last space before `max`
/// characters, with an ellipsis; spans past the cut end there.
pub fn cut(inline: &crate::markdown::Inline, max: usize) -> crate::markdown::Inline {
    let Some((limit, _)) = inline.text.char_indices().nth(max) else {
        return inline.clone();
    };
    let at = inline.text[..limit].rfind(' ').unwrap_or(limit);
    let spans = inline
        .spans
        .iter()
        .filter(|(r, _)| r.start < at)
        .map(|(r, span)| (r.start..r.end.min(at), *span))
        .collect();
    crate::markdown::Inline {
        text: format!("{}\u{2026}", inline.text[..at].trim_end()),
        spans,
    }
}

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
    Machine(String),
}

impl Scope {
    fn level(&self) -> &'static str {
        match self {
            Scope::Session(_) => LEVEL_SESSION,
            Scope::Project(_) => LEVEL_PROJECT,
            Scope::Machine(_) => LEVEL_MACHINE,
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
pub fn provenance(row: &Shown) -> (Option<&'static str>, Option<&'static str>) {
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

/// A fact just forgotten, which Undo brings back while it shows.
struct Undo {
    fact: Fact,
    _expire: Task<()>,
}

pub struct MemoryPanel {
    client: Client,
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
    proposals: Vec<Proposal>,
    pub project: String,
    error: Option<String>,
    editing: Option<Editing>,
    undo: Option<Undo>,
    /// The fact whose move choices show.
    moving: Option<String>,
    /// Every fact shows, rather than the first `SHOWN`.
    all: bool,
    /// Facts with a change on its way.
    busy: HashSet<String>,
    /// Counts the panel's renders, for tests of how often it redraws.
    pub renders: u64,
    settling: Option<Task<()>>,
    /// A change arrived while a listing was on its way: list again.
    dirty: bool,
    /// The fact a forget is on its way for, which Undo offers once the
    /// server forgot it.
    forgetting: Option<Fact>,
    /// Follows the store while the panel lives, from the first listing.
    watching: Option<Task<()>>,
}

/// What the thread that follows the store tells the panel.
enum Watched {
    Version(Box<Version>),
    /// The watch connected again and may have missed versions.
    Reconnected,
}

impl EventEmitter<JumpTo> for MemoryPanel {}
impl EventEmitter<OpenSource> for MemoryPanel {}

impl MemoryPanel {
    pub fn new(client: Client, scope: Scope, cx: &mut Context<Self>) -> Self {
        let mut panel = Self::detached(client, scope);
        panel.refresh(cx);
        panel
    }

    /// A panel that asks its server nothing, for tests and benchmarks.
    pub fn detached(client: Client, scope: Scope) -> Self {
        Self {
            client,
            scope,
            current: None,
            order: Vec::new(),
            uses: Vec::new(),
            tidied: HashMap::new(),
            replaced: HashMap::new(),
            expanded: HashSet::new(),
            rows: Vec::new(),
            proposals: Vec::new(),
            project: String::new(),
            error: None,
            editing: None,
            undo: None,
            moving: None,
            all: false,
            busy: HashSet::new(),
            renders: 0,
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
        self.rows = self.shown();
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
        self.proposals = proposals.into_iter().filter(|p| self.concerns(p)).collect();
        self.tidied = list.tidied;
        self.rows = self.shown();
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
            Scope::Machine(_) => {
                p.level == LEVEL_MACHINE
                    || self
                        .current
                        .as_ref()
                        .is_some_and(|c| c.contains_key(&p.fact))
            }
        }
    }

    /// Asks the server for the facts again, once changes settle.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.settling.is_some() {
            self.dirty = true;
            return;
        }
        let (client, scope) = (self.client.clone(), self.scope.clone());
        self.settling = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SETTLE).await;
            let answer = cx
                .background_executor()
                .spawn(async move { list(&client, &scope) })
                .await;
            let _ = this.update(cx, |panel, cx| {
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

    /// Follows the store's changes after `seq` on a thread of its own
    /// and lists again after each that concerns the panel; the thread
    /// ends at the next keep-alive once the panel is gone.
    fn watch(&self, seq: u64, cx: &mut Context<Self>) -> Task<()> {
        let (tx, rx) = async_channel::bounded::<Watched>(64);
        let client = self.client.clone();
        std::thread::spawn(move || watch_store(&client, seq, &tx));
        cx.spawn(async move |this, cx| {
            while let Ok(watched) = rx.recv().await {
                let alive = this.update(cx, |panel, cx| {
                    let concerns = match &watched {
                        Watched::Version(v) => panel.concerns_version(v),
                        Watched::Reconnected => true,
                    };
                    if concerns {
                        panel.refresh(cx);
                    }
                });
                if alive.is_err() {
                    return;
                }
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
                Scope::Machine(_) => v.fact.level == LEVEL_MACHINE,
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
            EditorEvent::Complete | EditorEvent::Move(_) | EditorEvent::Pasted => {}
        });
        self.moving = None;
        self.editing = Some(Editing {
            id,
            editor,
            saving: false,
            take_focus: true,
            _events: events,
        });
        cx.notify();
    }

    pub fn cancel_edit(&mut self, cx: &mut Context<Self>) {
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
                    Scope::Machine(_) => String::new(),
                },
                text,
                pinned: false,
            };
            let client = self.client.clone();
            self.send(cx, String::new(), move || client.add_fact(&draft).map(drop));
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

    pub fn toggle_pin(&mut self, id: &str, cx: &mut Context<Self>) {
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
        self.send(cx, id, move || client.change_fact(&fact, &change).map(drop));
    }

    /// Runs a request off the main thread; the panel shows the fact as
    /// busy meanwhile and lists again after.
    fn send(
        &mut self,
        cx: &mut Context<Self>,
        id: String,
        request: impl FnOnce() -> Result<(), ev_client::Error> + Send + 'static,
    ) {
        self.busy.insert(id.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { request() })
                .await;
            let _ = this.update(cx, |panel, cx| {
                panel.busy.remove(&id);
                let editing = panel
                    .editing
                    .as_ref()
                    .is_some_and(|e| e.saving && e.id == id);
                let forgot = panel.forgetting.take_if(|f| f.id == id);
                match result {
                    Ok(()) => {
                        panel.error = None;
                        if editing {
                            panel.editing = None;
                        }
                        if let Some(fact) = forgot {
                            panel.offer_undo(fact, cx);
                        }
                    }
                    Err(err) => {
                        panel.error = Some(refused(&err));
                        if let Some(e) = panel.editing.as_mut().filter(|_| editing) {
                            e.saving = false;
                        }
                    }
                }
                panel.refresh(cx);
                cx.notify();
            });
        })
        .detach();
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
        Scope::Machine(_) => client.memory(LEVEL_MACHINE, "")?,
    };
    let Some(list) = list else {
        return Ok((None, Vec::new()));
    };
    Ok((Some(list), client.proposals()?))
}

/// Follows the store until the panel stops listening, reconnecting with
/// a growing wait.
fn watch_store(client: &Client, seq: u64, tx: &async_channel::Sender<Watched>) {
    let mut delay = Duration::from_secs(1);
    let mut after = seq;
    let mut first = true;
    loop {
        let mut connected = false;
        let ended = client.watch_memory(after, |v| {
            if tx.is_closed() {
                return ControlFlow::Break(());
            }
            if v.seq > 0 {
                after = v.seq;
                let _ = tx.try_send(Watched::Version(Box::new(v)));
            } else if !connected {
                // the end of the replay: a reconnect may have missed some.
                connected = true;
                delay = Duration::from_secs(1);
                if !std::mem::take(&mut first) {
                    let _ = tx.try_send(Watched::Reconnected);
                }
            }
            ControlFlow::Continue(())
        });
        if tx.is_closed() || matches!(ended, Err(ev_client::Error::Refused { .. })) {
            return;
        }
        std::thread::sleep(delay);
        delay = (delay * 2).min(Duration::from_secs(30));
    }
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

impl Render for MemoryPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        if let Some(editing) = self.editing.as_mut()
            && std::mem::take(&mut editing.take_focus)
        {
            gpui::Focusable::focus_handle(editing.editor.read(cx), cx).focus(window);
        }
        let view = cx.entity();
        let now = chrono::Utc::now().fixed_offset();
        let shown = &self.rows;
        let mut body = div().flex().flex_col().gap_1();
        for p in &self.proposals {
            body = body.child(self.proposal(p, &view));
        }
        if shown.is_empty() && self.current.is_some() {
            body = body.child(note(match self.scope {
                Scope::Session(_) => "This session used no memory yet.",
                _ => "Nothing remembered yet.",
            }));
        }
        let limit = if self.all { usize::MAX } else { SHOWN };
        for row in shown.iter().take(limit) {
            body = body.child(self.row(row, now, &view));
        }
        if shown.len() > limit {
            body = body.child(more_row(shown.len() - limit, &view));
        }
        if let Some(undo) = &self.undo {
            body = body.child(undo_row(&undo.fact, &view));
        }
        if let Some(error) = &self.error {
            body = body.child(
                div()
                    .text_xs()
                    .text_color(theme::danger())
                    .child(error.clone()),
            );
        }
        if self.current.is_some() {
            body = body.child(self.add_row(&view));
        }
        body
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
            .child(cards::level_chip(&f.level).mt(px(2.)))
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
                d.child(Self::actions(f, &group, view).ml_1p5())
            });
        let mut row_el = div()
            .group(group)
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_0p5()
            .py_1()
            .when(busy, |d| d.opacity(0.6))
            .child(head)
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
            cut(&row.inline, CLAMP_CHARS)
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

    /// Pin, move, and forget: quiet icons that show under the pointer,
    /// and the pin of a pinned fact always.
    fn actions(f: &Fact, group: &str, view: &Entity<Self>) -> Div {
        let button = |name: &str, icon: Icon, color: gpui::Rgba| {
            clickable(ElementId::Name(format!("{name}-{}", f.id).into()))
                .size(px(20.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.))
                .hover(|b| b.bg(theme::hover()))
                .child(icons::icon(icon, 12., color))
        };
        let hidden = |d: gpui::Stateful<Div>| {
            d.opacity(0.)
                .group_hover(group.to_string(), |s| s.opacity(1.))
        };
        let (pin, mover, forget) = (view.clone(), view.clone(), view.clone());
        let (a, b, c) = (f.id.clone(), f.id.clone(), f.id.clone());
        let color = if f.pinned {
            theme::accent()
        } else {
            theme::faint()
        };
        let pin_button = button("pin", Icon::Pin, color)
            .on_click(move |_, _, cx| pin.update(cx, |p, cx| p.toggle_pin(&a, cx)));
        div()
            .flex_none()
            .flex()
            .items_center()
            .child(if f.pinned {
                pin_button
            } else {
                hidden(pin_button)
            })
            .child(hidden(
                button("move", Icon::ArrowUpRight, theme::faint()).on_click(move |_, _, cx| {
                    let id = b.clone();
                    mover.update(cx, |p, cx| {
                        p.moving = (p.moving.as_deref() != Some(id.as_str())).then_some(id);
                        cx.notify();
                    });
                }),
            ))
            .child(hidden(button("forget", Icon::X, theme::faint()).on_click(
                move |_, _, cx| forget.update(cx, |p, cx| p.forget(&c, cx)),
            )))
    }

    /// Where the fact comes from and when it changed: in a session, a
    /// link to where it was added or recalled; elsewhere, the session
    /// that added it, a person, or consolidation, with Undo for its
    /// changes.
    fn meta(&self, row: &Shown, now: Time, view: &Entity<Self>) -> Div {
        let f = &row.fact;
        let mut parts = div()
            .pl(px(LEVEL_INDENT))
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
            .pl(px(LEVEL_INDENT))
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
            .into_any_element()
    }

    /// A faint row that writes a new fact at the panel's level.
    fn add_row(&self, view: &Entity<Self>) -> AnyElement {
        if let Some(e) = self.editing.as_ref().filter(|e| e.id.is_empty()) {
            return div()
                .flex()
                .items_start()
                .gap_2()
                .child(cards::level_chip(self.scope.level()).mt(px(2.)))
                .child(editor_box(&e.editor, e.saving))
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

/// Where the second line of a row starts, under the text after the chip.
const LEVEL_INDENT: f32 = 0.;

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
        .child(editor.clone())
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
/// every session in a checkout of the project starts with.
pub struct ProjectMemory {
    pub key: String,
    panel: Entity<MemoryPanel>,
    _events: Subscription,
}

impl EventEmitter<OpenSource> for ProjectMemory {}

impl ProjectMemory {
    pub fn new(client: Client, key: String, cx: &mut Context<Self>) -> Self {
        let panel = cx.new(|cx| {
            let mut panel = MemoryPanel::new(client, Scope::Project(key.clone()), cx);
            panel.project.clone_from(&key);
            panel
        });
        let events = cx.subscribe(&panel, |_, _, open: &OpenSource, cx| cx.emit(open.clone()));
        Self {
            key,
            panel,
            _events: events,
        }
    }
}

impl Render for ProjectMemory {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::ground())
            .child(
                cards::drag_region("memory-bar")
                    .h(px(theme::BAR))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_6()
                    .text_sm()
                    .child(icons::icon(Icon::Bookmark, 13., theme::faint()))
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .child(crate::root::project_name(&self.key)),
                    )
                    .child(div().text_color(theme::faint()).child("Memory")),
            )
            .child(
                div()
                    .id("memory-page")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .border_t_1()
                    .border_color(theme::border())
                    .px_8()
                    .pt_8()
                    .pb_12()
                    .flex()
                    .flex_col()
                    .items_center()
                    .child(
                        div()
                            .w_full()
                            .max_w(px(theme::MEASURE))
                            .flex()
                            .flex_col()
                            .gap_3()
                            .child(div().text_sm().text_color(theme::faint()).child(format!(
                                "Facts every session in {} starts with, on every machine.",
                                self.key
                            )))
                            .child(div().text_sm().child(self.panel.clone())),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn a_long_fact_is_cut_at_a_word_with_its_code() {
        let fact = crate::markdown::inline("Run `TZ=UTC make test` before every commit please");
        let short = cut(&fact, 24);
        assert_eq!(short.text, "Run TZ=UTC make test\u{2026}");
        assert_eq!(short.spans.len(), 1);
        assert_eq!(cut(&fact, 500), fact);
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
}
