//! The memory panel: the facts of one scope (a session in its Details
//! view, a machine on its page, a project) as a calm list, as the old
//! viewer's panel (`144c5067:crates/ev-view/src/memory.rs`) behaves.
//!
//! The rows come from the data plane ([`ev_live::MemoryListWatch`]),
//! built and worded there: the panel reads them by index and formats
//! nothing in a steady frame. What is the reader's own lives here: the
//! field of a fact being written, the text an Escape put aside (kept
//! until the reader leaves the panel), the menu of "Move to", the
//! `Forgot` line and its 10 seconds, the changes on their way and what
//! became of the last one.
//!
//! Layout: the panel is one column on its view's text edge. A row is a
//! list item whose fill hangs [`bleed::CHROME`] beside the text: the fact
//! in the `prose` role, which wraps, its second line in the `label` role
//! and `text_3`, and three Ghost icon buttons (edit, move, forget) that
//! show while the pointer is over the row or the keyboard is in it; their
//! room is kept when they are hidden, so the text does not reflow.

use std::cell::Cell;
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use std::time::Duration;

use ev_draw::color::Paint;
use ev_draw::text::TextStyle;
use ev_host::Time;
use ev_live::{
    Fact, Gone, Hub, MemoryAct, MemoryDone, MemoryListWatch, MemoryRow, MemoryScope, MemorySnap,
    Recover, RequestError, Suggestion,
};
use ev_protocol::{LEVEL_MACHINE, LEVEL_PROJECT, LEVEL_SESSION};
use ev_ui::{Align, Edges, Id, Role, Sizing, Style, TextFieldState, TextFieldStyle, Ui};
use rustc_hash::{FxHashMap, FxHashSet, FxHasher};

use super::controls::{Button, Kind as ButtonKind, button, field_edge, ghost_icon};
use super::viewmenu::{self, Item};
use crate::icons::{Icon, Mark};
use crate::theme::{Styles, bleed, height, radius, role, space};

/// How many facts a panel draws before it offers to show the rest: a
/// page of hundreds would cost the frame (the old panel's `SHOWN`).
pub const SHOWN: usize = 40;

/// How long a forgotten fact can be brought back with Undo.
pub const UNDO_FOR: Duration = Duration::from_secs(10);

/// What the field asks for.
const PLACEHOLDER: &str = "A fact in one or two sentences";
/// What the field says under it.
pub const HINT: &str = "Enter to save \u{b7} Esc to cancel";

/// The empty session panel's line.
pub const EMPTY_SESSION: &str = "This session used no memory yet.";
/// The empty line of a machine's or a project's panel.
pub const EMPTY: &str = "Nothing remembered yet.";
const UNVERIFIED_WARNING: &str = "The memory connection could not be verified while edits were in flight. Previous changes may have applied. Your input is kept; check before trying again.";
const UNDO_VERIFY_NOTE: &str = "Undo is unavailable until this memory connection is verified.";
pub const CONNECTION_WARNING: &str = "The machine connection changed while memory edits were in flight. Check whether they applied before trying again.";
const UNDO_CONNECTION_NOTE: &str = "The machine connection changed. Undo for the previous connection is no longer available; check its memory before changing it.";

/// A callback's panel incarnation and exact ticket. Keeping the Arc in
/// flight prevents a recreated panel from reusing its identity.
#[derive(Clone, Debug)]
pub struct Ticket {
    incarnation: Arc<()>,
    number: u64,
}

impl PartialEq for Ticket {
    fn eq(&self, other: &Self) -> bool {
        self.number == other.number && Arc::ptr_eq(&self.incarnation, &other.incarnation)
    }
}

impl Eq for Ticket {}

/// What a change was, for its answer.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    Remember,
    Edit,
    Forget,
    /// Undo of a forget, from the `Forgot` line.
    Undo,
    Restore,
    Move,
    Accept,
    Reject,
    UndoMerge,
}

impl Kind {
    /// The verb of a failure: "Could not forget".
    fn verb(self) -> &'static str {
        match self {
            Self::Remember => "remember",
            Self::Edit => "save",
            Self::Forget => "forget",
            Self::Undo => "undo",
            Self::Restore => "restore",
            Self::Move => "move",
            Self::Accept => "accept",
            Self::Reject => "reject",
            Self::UndoMerge => "undo the merge",
        }
    }

    /// The noun of an uncertain end: "The forget may have been applied".
    fn noun(self) -> &'static str {
        match self {
            Self::Remember | Self::Edit => "fact",
            Self::Forget => "forget",
            Self::Undo => "undo",
            Self::Restore => "restore",
            Self::Move => "move",
            Self::Accept | Self::Reject => "decision",
            Self::UndoMerge => "undo of the merge",
        }
    }
}

/// A change the reader asked for, to send.
pub struct Send {
    pub kind: Kind,
    pub act: MemoryAct,
    /// The fact or the suggestion it is about; empty for a new fact.
    pub id: Arc<str>,
    /// The text sent, for a fact written.
    pub text: String,
    /// The field that sent it, for a fact written.
    pub generation: u64,
}

/// A change on its way, as its answer finds it again.
pub struct Sent {
    binding: u64,
    origin: Origin,
    equivalent: Option<u64>,
    retired: bool,
    answer: Option<MemoryDone>,
    kind: Kind,
    id: Arc<str>,
    text: String,
    generation: u64,
}

/// Finalized at watch stop; the inner None proves no capability was acquired.
enum Origin {
    Live,
    Stopped(Option<Arc<ev_live::MemoryConnection>>),
}

/// The field of a fact being written in place.
pub struct FactEdit {
    /// The original target survives a replacement report that omits it.
    target: Option<Arc<Fact>>,
    orphaned: bool,
    send: Option<u64>,
    /// The fact's id; empty for a new fact.
    pub id: Arc<str>,
    /// Which opening of a field this is: an answer acts on the field that
    /// sent it and on no other.
    pub generation: u64,
    pub state: TextFieldState,
    /// The text was sent and has not come back.
    pub saving: bool,
    /// Why the last save did not take, or that it may have.
    pub note: Option<Told>,
    focus: bool,
}

/// What became of a change that did not simply take.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Told {
    pub text: String,
    /// It may have been made: said in the second ink, not as a failure.
    pub uncertain: bool,
}

/// The "Move to" menu of a fact.
struct Moving {
    id: Arc<str>,
    items: Vec<Item>,
    levels: Vec<&'static str>,
    cursor: Cell<usize>,
}

/// A fact just forgotten, which Undo brings back while its line shows.
struct Forgot {
    connection: Option<Arc<ev_live::MemoryConnection>>,
    verified: bool,
    fact: Arc<Fact>,
    line: String,
    /// When the line goes, set by the first frame that draws it.
    until: Option<Time>,
}

/// Connection notices persist independently of later binding recovery.
#[derive(Default)]
struct ConnectionNotices {
    changed: bool,
    unverified: bool,
    undo_retired: bool,
}

/// The state of one panel, kept in memory only.
#[derive(Default)]
pub struct Panel {
    incarnation: Arc<()>,
    binding: u64,
    scope: Option<MemoryScope>,
    compared: Option<Result<Arc<ev_live::MemoryConnection>, ()>>,
    buffered: usize,
    notices: ConnectionNotices,
    watch: Option<MemoryListWatch>,
    /// Counts the watches the panel started: a watch's generations count
    /// from zero, so what was taken is known by the watch and the
    /// generation together.
    serial: u64,
    snap: Arc<MemorySnap>,
    /// The watch and the slot generation `snap` came from.
    taken: (u64, u64),
    /// The header's count, written when the rows change.
    count: String,
    /// The uses last handed to the watch, by address.
    uses: usize,
    all: bool,
    pub edit: Option<FactEdit>,
    opened: u64,
    /// The text of a field closed with Escape, by fact (empty for a new
    /// one), until the reader leaves the panel.
    drafts: FxHashMap<Arc<str>, String>,
    moving: Option<Moving>,
    forgot: Option<Forgot>,
    /// The facts and suggestions with a change on its way.
    busy: FxHashSet<Arc<str>>,
    /// What became of the last change of a fact, a suggestion or the
    /// `Forgot` line (by the forgotten fact's id), until the next one.
    told: Option<(Arc<str>, Told)>,
    next: u64,
    sent: FxHashMap<u64, Sent>,
    /// Changes of what the panel shows that a click made, for a frame.
    moves: u64,
    /// The row whose actions show as under the pointer: a screenshot's
    /// pose, which has no pointer.
    posed: Option<Arc<str>>,
    /// The styles of the rows' inline Markdown, for the rows of `taken`.
    inline: Inline,
    /// How many rows "Show N more" counts, and its words.
    more: (usize, String),
}

/// The spans of each row's words in the text styles they draw in, for
/// the rows the panel shows: a steady frame hands them to the labels as
/// they are, and the labels shape nothing. The data plane parsed the
/// spans; this only gives each its two text styles. A new snapshot keeps
/// the buffers of every row whose fact is the same (by id and text, the
/// spans' only input) wherever it moved, and builds the others; rows
/// past the shown ones are built when "Show N more" shows them.
#[derive(Default)]
struct Inline {
    /// The watch and the slot generation the spans were built for;
    /// zeros for none.
    taken: (u64, u64),
    /// The spans of the snapshot's first rows, in its order.
    rows: Vec<RowSpans>,
    /// The last snapshot's rows while a new one takes them, and where
    /// each is by its fact's key: kept for their capacity.
    spare: Vec<Option<RowSpans>>,
    index: rustc_hash::FxHashMap<u64, usize>,
    /// How many rows' spans were built, in all.
    #[cfg(feature = "probe")]
    prepared: u64,
}

struct RowSpans {
    /// The fact they were built for.
    fact: Arc<Fact>,
    ranges: Vec<std::ops::Range<usize>>,
    /// In the prose ink, and in the faint one of a row that is gone or
    /// busy.
    styles: Vec<TextStyle>,
    faint: Vec<TextStyle>,
}

impl Inline {
    /// Builds the spans of `snap`'s first `shown` rows that are new.
    fn update(
        &mut self,
        snap: &MemorySnap,
        (taken, shown): ((u64, u64), usize),
        styles: &Styles,
        look: &Look,
    ) {
        let shown = shown.min(snap.rows.len());
        if self.taken == taken && self.rows.len() >= shown {
            return;
        }
        if self.taken != taken {
            self.taken = taken;
            self.index.clear();
            self.spare.clear();
            for (at, old) in self.rows.drain(..).enumerate() {
                self.index.insert(key(&old.fact.id), at);
                self.spare.push(Some(old));
            }
        }
        for row in &snap.rows[self.rows.len()..shown] {
            let kept = self
                .index
                .get(&key(&row.fact.id))
                .and_then(|&at| self.spare.get_mut(at))
                .filter(|old| {
                    old.as_ref().is_some_and(|old| {
                        old.fact.id == row.fact.id
                            && (Arc::ptr_eq(&old.fact, &row.fact) || old.fact.text == row.fact.text)
                    })
                })
                .and_then(Option::take);
            let spans = if let Some(mut old) = kept {
                old.fact = Arc::clone(&row.fact);
                old
            } else {
                #[cfg(feature = "probe")]
                {
                    self.prepared += 1;
                }
                RowSpans::new(row, styles, look)
            };
            self.rows.push(spans);
        }
    }
}

impl RowSpans {
    fn new(row: &MemoryRow, styles: &Styles, look: &Look) -> Self {
        let style = |base: TextStyle, span: &ev_live::row::Span| {
            crate::feed::paint::text::span_style(styles, base, span.style)
        };
        let spans = row.spans.iter().filter(|span| {
            let range = span.range.start as usize..span.range.end as usize;
            range.start < range.end && row.words.get(range).is_some()
        });
        Self {
            fact: Arc::clone(&row.fact),
            ranges: spans
                .clone()
                .map(|span| span.range.start as usize..span.range.end as usize)
                .collect(),
            styles: spans.clone().map(|span| style(look.prose, span)).collect(),
            faint: spans.map(|span| style(look.faint_prose, span)).collect(),
        }
    }
}

/// What a screenshot shows of a listed panel.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Scene {
    /// The list as it is.
    List,
    /// The first fact's actions, as under the pointer.
    Actions,
    /// The field of the last fact, open with a change typed.
    Edit,
    /// The `Forgot` line of the first fact.
    Forgot,
    /// The "Move to" menu of the first fact.
    Move,
    /// The panel-wide warning after an endpoint changes during a write.
    Rebound,
    /// A retained editor whose fact is absent from the new report.
    Orphaned,
    /// Why an Undo from the previous endpoint is no longer offered.
    PreviousUndo,
    /// An unverified replacement with a retained draft.
    Unverified,
    /// Completed Undo awaiting verification of its original endpoint.
    UndoUnverified,
}

/// The key of a fact's row, from its id.
fn key(id: &str) -> u64 {
    let mut hasher = FxHasher::default();
    id.hash(&mut hasher);
    hasher.finish()
}

impl Panel {
    /// Watches `scope` while the panel is on screen: the first call, or a
    /// call for another scope, starts the watch.
    pub fn show_scope(&mut self, hub: &Hub, scope: &MemoryScope) {
        if self.watch.as_ref().is_some_and(|w| w.scope() == scope) {
            return;
        }
        if self.scope.as_ref().is_some_and(|old| old != scope) {
            *self = Self::default();
        }
        self.start_watch(hub.watch_memory_list(scope.clone()), scope);
    }

    /// The panel left the screen. Finalize its admission before retaining
    /// its input and tickets for comparison with a later watch.
    pub fn leave(&mut self) {
        if self.stop_watch().is_some() {
            self.drafts.clear();
            self.moving = None;
        }
    }

    /// Finalizes old admission and opens on the selected actual capability.
    pub(crate) fn rebind(
        &mut self,
        hub: &Hub,
        scope: &MemoryScope,
        connection: Arc<ev_live::MemoryConnection>,
    ) {
        self.stop_watch();
        self.start_watch(
            hub.watch_memory_list_bound(scope.clone(), Arc::clone(&connection)),
            scope,
        );
        self.compare(&Ok(connection));
        self.moves += 1;
    }

    /// The watch, while the panel is on screen.
    pub fn watch(&self) -> Option<&MemoryListWatch> {
        self.watch.as_ref()
    }

    /// Hands what the session met to the watch, when it changed.
    pub fn set_uses(&mut self, uses: &Arc<[ev_protocol::MemoryUse]>) {
        let at = Arc::as_ptr(uses).cast::<()>() as usize;
        if let Some(watch) = &self.watch
            && self.uses != at
        {
            self.uses = at;
            watch.set_uses(uses);
        }
    }

    /// Whether the data plane published rows the panel has not taken.
    pub fn stale(&self) -> bool {
        self.watch
            .as_ref()
            .is_some_and(|w| (self.serial, w.slot().generation()) != self.taken)
    }

    /// Takes the newest rows. Whether they changed.
    pub fn sync(&mut self) -> bool {
        self.reconcile();
        let Some(watch) = &self.watch else {
            return false;
        };
        let slot = watch.slot();
        if (self.serial, slot.generation()) == self.taken {
            return false;
        }
        let (snap, generation) = slot.load_with_generation();
        self.taken = (self.serial, generation);
        if snap.rows.len() != self.snap.rows.len() || self.count.is_empty() {
            self.count = if snap.rows.is_empty() {
                String::new()
            } else {
                snap.rows.len().to_string()
            };
        }
        self.snap = snap;
        true
    }

    /// How many rows' spans the panel prepared since its watch started.
    #[cfg(feature = "probe")]
    pub fn prepared(&self) -> u64 {
        self.inline.prepared
    }

    /// The rows the panel shows.
    pub fn snap(&self) -> &MemorySnap {
        &self.snap
    }

    /// The header's count, empty for none, taken out of the panel while a
    /// header borrows it ([`Panel::put_count`] gives it back).
    pub fn take_count(&mut self) -> String {
        std::mem::take(&mut self.count)
    }

    /// Gives back the count [`Panel::take_count`] took.
    pub fn put_count(&mut self, count: String) {
        self.count = count;
    }

    /// Nothing to show but the way to remember something.
    pub fn is_empty(&self) -> bool {
        self.snap.rows.is_empty()
            && self.snap.suggestions.is_empty()
            && self.snap.error.is_none()
            && self.snap.watch_error.is_none()
            && self.edit.is_none()
            && self.forgot.is_none()
            && self.told.is_none()
            && !self.notices.changed
            && !self.notices.unverified
            && !self.notices.undo_retired
    }

    /// Opens the field of a new fact, with the text an Escape kept.
    pub fn start_remember(&mut self) {
        self.start("".into(), "");
    }

    fn start(&mut self, id: Arc<str>, text: &str) {
        self.opened += 1;
        let mut state = TextFieldState::new();
        match self.drafts.remove(&id) {
            Some(kept) => state.set_text(&kept),
            None => state.set_text(text),
        }
        self.moving = None;
        self.told = None;
        self.edit = Some(FactEdit {
            orphaned: false,
            send: None,
            target: self
                .snap
                .rows
                .iter()
                .find(|row| *row.fact.id == *id)
                .map(|row| Arc::clone(&row.fact)),
            id,
            generation: self.opened,
            state,
            saving: false,
            note: None,
            focus: true,
        });
        self.moves += 1;
    }

    /// Closes the field and keeps its text for the next opening of the
    /// same fact, until the reader leaves. Text that is on its way to the
    /// server is not kept: its answer tells what became of it.
    fn cancel(&mut self) {
        if let Some(edit) = self.edit.take() {
            let text = edit.state.text();
            if !text.trim().is_empty() && !edit.saving {
                self.drafts.insert(edit.id, text.to_owned());
            }
            self.moves += 1;
        }
    }

    /// Notes a change that is sent, and gives the ticket its answer names.
    pub fn track(&mut self, send: &Send) -> Ticket {
        self.next += 1;
        if !send.id.is_empty() {
            self.busy.insert(Arc::clone(&send.id));
        }
        if matches!(send.kind, Kind::Remember | Kind::Edit)
            && let Some(edit) = self.edit.as_mut()
            && edit.generation == send.generation
        {
            edit.saving = true;
            edit.send = Some(self.next);
            edit.note = None;
        }
        self.told = None;
        self.sent.insert(
            self.next,
            Sent {
                binding: self.binding,
                origin: Origin::Live,
                equivalent: None,
                retired: false,
                answer: None,
                kind: send.kind,
                id: Arc::clone(&send.id),
                text: send.text.clone(),
                generation: send.generation,
            },
        );
        self.moves += 1;
        Ticket {
            incarnation: Arc::clone(&self.incarnation),
            number: self.next,
        }
    }

    /// Takes the answer of the change `ticket`. An answer the panel does
    /// not wait for (the panel was replaced since) is dropped. What the
    /// window says elsewhere is returned: the end of a fact written from a
    /// field that is gone, or an addition the list may not show yet.
    pub fn answered(&mut self, ticket: &Ticket, answer: MemoryDone, scope: &str) -> Option<String> {
        if !Arc::ptr_eq(&ticket.incarnation, &self.incarnation) {
            return None;
        }
        let sent = self.sent.get_mut(&ticket.number)?;
        if !sent.retired && !sent.current(self.binding) {
            if sent.answer.is_none() {
                sent.answer = Some(answer);
                self.buffered += 1;
            }
            return None;
        }
        let sent = self.sent.remove(&ticket.number)?;
        if sent.retired {
            return None;
        }
        self.moves += 1;
        if !sent.id.is_empty()
            && !self
                .sent
                .values()
                .any(|s| s.current(self.binding) && s.id == sent.id)
        {
            self.busy.remove(&sent.id);
        }
        match sent.kind {
            Kind::Remember | Kind::Edit => self.written(ticket.number, &sent, answer, scope),
            kind => {
                match (kind, answer) {
                    (Kind::Forget, Ok(Some(fact))) => {
                        // the words as the row showed them, without marks
                        let words = ev_live::row::inline_words(&fact.text);
                        let line = format!("Forgot \u{201c}{words}\u{201d}");
                        self.forgot = Some(Forgot {
                            connection: self.origin_of(&sent),
                            verified: true,
                            fact,
                            line,
                            until: None,
                        });
                    }
                    (Kind::Undo, Ok(_)) => self.forgot = None,
                    (_, Ok(_)) => {}
                    (kind, Err(error)) => self.told = Some((sent.id, told(kind, &error))),
                }
                None
            }
        }
    }

    /// The end of a fact written from a field: it closes the field that
    /// sent it while the field still holds what was sent; text typed
    /// since is never lost.
    fn written(
        &mut self,
        ticket: u64,
        sent: &Sent,
        answer: MemoryDone,
        scope: &str,
    ) -> Option<String> {
        let edit = self
            .edit
            .as_mut()
            .filter(|e| e.generation == sent.generation && e.send == Some(ticket));
        match (answer, edit) {
            (Ok(_), Some(edit)) => {
                if edit.state.text().trim() == sent.text {
                    self.edit = None;
                } else {
                    edit.saving = false;
                }
                (sent.kind == Kind::Remember).then(|| format!("Remembered for {scope}"))
            }
            (Ok(_), None) => Some(match sent.kind {
                Kind::Remember => format!("Remembered for {scope}"),
                _ => format!("Saved {}", quoted(&sent.text)),
            }),
            (Err(error), Some(edit)) => {
                edit.saving = false;
                edit.note = Some(told(sent.kind, &error));
                None
            }
            (Err(error), None) if error.is_uncertain() => Some(format!(
                "{} may have been saved: {error}",
                quoted(&sent.text)
            )),
            (Err(error), None) => Some(format!(
                "Could not {} {}: {error}",
                sent.kind.verb(),
                quoted(&sent.text)
            )),
        }
    }

    /// Whether a change is on its way.
    pub fn waiting(&self) -> bool {
        !self.sent.is_empty()
    }

    /// Poses the listed panel for a screenshot: nothing is sent.
    pub fn pose(&mut self, scene: Scene, session: bool) {
        self.notices.changed = false;
        self.notices.unverified = false;
        self.notices.undo_retired = false;
        match scene {
            Scene::Unverified => {
                self.pose(Scene::Orphaned, session);
                self.notices.changed = false;
                self.notices.unverified = true;
                return;
            }
            Scene::UndoUnverified => {
                self.pose(Scene::Forgot, session);
                if let Some(forgot) = self.forgot.as_mut() {
                    forgot.verified = false;
                }
                return;
            }
            Scene::Rebound => {
                self.notices.changed = true;
                return;
            }
            Scene::PreviousUndo => {
                self.notices.undo_retired = true;
                return;
            }
            Scene::Orphaned => {
                self.notices.changed = true;
                let fact = Arc::new(Fact {
                    id: "retained-fact".into(),
                    level: LEVEL_MACHINE.into(),
                    text: "Deploys need the VPN.".into(),
                    ..Fact::default()
                });
                self.start(
                    fact.id.as_str().into(),
                    "Deploys need the VPN and the signed release tag.",
                );
                if let Some(edit) = self.edit.as_mut() {
                    edit.target = Some(fact);
                }
                return;
            }
            Scene::List | Scene::Actions | Scene::Edit | Scene::Forgot | Scene::Move => {}
        }
        let rows = Arc::clone(&self.snap.rows);
        let live = |r: &&MemoryRow| r.gone == Gone::No;
        let (Some(first), Some(last)) = (rows.iter().find(live), rows.iter().rfind(live)) else {
            return;
        };
        let id: Arc<str> = first.fact.id.as_str().into();
        // a pose starts from the plain list: the window keeps a panel per
        // session, and the poses of one session follow each other
        self.posed = None;
        self.forgot = None;
        self.moving = None;
        self.edit = None;
        match scene {
            Scene::Rebound
            | Scene::Orphaned
            | Scene::PreviousUndo
            | Scene::Unverified
            | Scene::UndoUnverified
            | Scene::List => {}
            Scene::Actions => self.posed = Some(id),
            Scene::Edit => {
                let text = format!("{} Check it after each change.", last.fact.text);
                self.start(last.fact.id.as_str().into(), &text);
            }
            Scene::Forgot => {
                self.forgot = Some(Forgot {
                    connection: self
                        .watch
                        .as_ref()
                        .and_then(MemoryListWatch::connection)
                        .and_then(Result::ok),
                    verified: true,
                    line: format!("Forgot \u{201c}{}\u{201d}", first.words),
                    fact: Arc::clone(&first.fact),
                    until: None,
                });
            }
            Scene::Move => {
                let levels = levels(&first.fact, !self.snap.project.is_empty(), session);
                let items = levels
                    .iter()
                    .map(|level| Item {
                        label: level_label(level),
                        key: String::new(),
                        enabled: true,
                    })
                    .collect();
                self.posed = Some(Arc::clone(&id));
                self.moving = Some(Moving {
                    id,
                    items,
                    levels,
                    cursor: Cell::new(0),
                });
            }
        }
        self.moves += 1;
    }

    fn shape(&self) -> (u64, bool, usize) {
        (self.moves, self.all, self.drafts.len())
    }
}

/// What a person recognizes a fact by: the start of its text.
fn quoted(text: &str) -> String {
    const SHOWN: usize = 40;
    let head: String = text.chars().take(SHOWN).collect();
    let more = if text.chars().count() > SHOWN {
        "\u{2026}"
    } else {
        ""
    };
    format!("\u{201c}{head}{more}\u{201d}")
}

/// What became of a change that did not take: a refusal in the server's
/// words, or an end that may hide a change that was made.
fn told(kind: Kind, error: &RequestError) -> Told {
    if error.is_uncertain() {
        let text = match kind {
            Kind::Remember | Kind::Edit => format!(
                "The fact may have been saved: {error}. Your text is kept; check the \
                 list before saving again."
            ),
            kind => format!("The {} may have been applied: {error}", kind.noun()),
        };
        Told {
            text,
            uncertain: true,
        }
    } else {
        Told {
            text: format!("Could not {}: {error}", kind.verb()),
            uncertain: false,
        }
    }
}

/// The text styles of the panel, from the window's.
struct Look {
    prose: TextStyle,
    faint_prose: TextStyle,
    note: TextStyle,
    label: TextStyle,
    danger: TextStyle,
    /// A word that acts, in the link's ink, and under the pointer.
    link: TextStyle,
    link_hover: TextStyle,
}

impl Look {
    fn new(styles: &Styles) -> Self {
        let ink = |style: &TextStyle, slot: u8| TextStyle {
            paint: Paint::indexed(slot),
            ..*style
        };
        Self {
            prose: styles.prose,
            faint_prose: ink(&styles.prose, role::TEXT_3),
            note: ink(&styles.label, role::TEXT_3),
            label: styles.label,
            danger: ink(&styles.label, role::DANGER),
            link: ink(&styles.label, role::BLUE),
            link_hover: TextStyle {
                underline: true,
                ..ink(&styles.label, role::BLUE)
            },
        }
    }
}

/// Where the panel is.
pub struct Place<'a> {
    /// A session's panel, which can move a fact into its session.
    pub session: bool,
    /// "this session", "this machine", "this project".
    pub scope: &'a str,
}

/// What the reader asked of the panel in a frame.
#[derive(Default)]
pub struct Out {
    pub send: Option<Send>,
    /// The fact whose "in this session" was clicked: the window shows the
    /// place in the conversation where the session met it.
    pub jump: Option<Arc<str>>,
}

/// Declares the panel: suggestions, the rows, "Show N more", the
/// `Forgot` line, the listing's error, and "Remember something" or its
/// field.
// keep declarations and edits in panel order
#[allow(clippy::too_many_lines)]
pub fn show(
    ui: &mut Ui,
    styles: &Styles,
    marks: &mut Vec<Mark>,
    panel: &mut Panel,
    place: &Place,
) -> Out {
    let look = Look::new(styles);
    let mut out = Out::default();
    let before = panel.shape();
    let shown = if panel.all {
        panel.snap.rows.len()
    } else {
        panel.snap.rows.len().min(SHOWN)
    };
    panel
        .inline
        .update(&panel.snap, (panel.taken, shown), styles, &look);
    expire(ui, panel);
    let column = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .gap(space::S4);
    ui.container(Id::new("memory-panel"), &column, |ui| {
        if panel.notices.changed {
            padded(ui, Id::new("connection-warning"), |ui| {
                ui.label(Id::new("t"), CONNECTION_WARNING, &look.label, true);
            });
        }
        if panel.notices.unverified {
            padded(ui, Id::new("unverified-warning"), |ui| {
                ui.label(Id::new("t"), UNVERIFIED_WARNING, &look.label, true);
            });
        }
        if panel.notices.undo_retired {
            padded(ui, Id::new("connection-note"), |ui| {
                ui.label(Id::new("t"), UNDO_CONNECTION_NOTE, &look.label, true);
            });
        }
        let snap = Arc::clone(&panel.snap);
        if let Some(error) = &snap.watch_error {
            padded(ui, Id::new("watch-warning"), |ui| {
                ui.label(Id::new("t"), error, &look.label, true);
            });
        }
        for (at, suggestion) in snap.suggestions.iter().enumerate() {
            suggest(ui, styles, &look, panel, at as u64, suggestion, &mut out);
        }
        let rows = Style::column().size(Sizing::GROW, Sizing::FIT);
        let mut edited_row = false;
        ui.container(Id::new("rows"), &rows, |ui| {
            for (at, row) in snap.rows[..shown].iter().enumerate() {
                edited_row |= panel
                    .edit
                    .as_ref()
                    .is_some_and(|edit| *edit.id == *row.fact.id);
                fact_row(ui, styles, &look, marks, panel, (at, row), place, &mut out);
                edited_row |= panel
                    .edit
                    .as_ref()
                    .is_some_and(|edit| *edit.id == *row.fact.id);
            }
        });
        if !edited_row && panel.edit.as_ref().is_some_and(|edit| !edit.id.is_empty()) {
            if let Some(edit) = panel.edit.as_mut()
                && !edit.orphaned
            {
                edit.orphaned = true;
                edit.focus = true;
            }
            padded(ui, Id::new("retained-editor-note"), |ui| {
                ui.label(
                    Id::new("t"),
                    "Editing a fact not in the current report. Your text is kept.",
                    &look.label,
                    true,
                );
            });
            field(ui, &look, panel, &mut out);
        }
        if snap.rows.len() > shown {
            // worded when the count changes, not every frame
            let hidden = snap.rows.len() - shown;
            if panel.more.0 != hidden {
                panel.more = (hidden, format!("Show {hidden} more"));
            }
            let spec = Button::new(ButtonKind::Ghost, &panel.more.1).chrome();
            if button(ui, styles, None, Id::new("more"), spec) {
                panel.all = true;
            }
        }
        forgot_line(ui, &look, panel, &mut out);
        if let Some(error) = &snap.error {
            padded(ui, Id::new("error"), |ui| {
                ui.label(Id::new("t"), error, &look.label, true);
            });
        }
        if panel.edit.as_ref().is_some_and(|e| e.id.is_empty()) {
            field(ui, &look, panel, &mut out);
        } else {
            let spec = Button::new(ButtonKind::Ghost, "Remember something")
                .icon(Icon::Plus)
                .chrome();
            if button(ui, styles, Some(marks), Id::new("remember"), spec) {
                panel.start_remember();
            }
        }
    });
    if panel.shape() != before {
        ui.request_frame();
    }
    out
}

/// Drops the `Forgot` line once its time is up, and asks for the one
/// frame that does it: the time is asked again in every frame drawn
/// meanwhile, since the driver keeps only the earliest time a frame asked
/// for. It asks for no other frame.
fn expire(ui: &mut Ui, panel: &mut Panel) {
    let Some(forgot) = panel.forgot.as_mut() else {
        return;
    };
    let now = ui.frame_time().now;
    let until = *forgot.until.get_or_insert(now + UNDO_FOR);
    if now >= until {
        let id = Arc::from(forgot.fact.id.as_str());
        panel.forgot = None;
        panel.told.take_if(|(told, _)| *told == id);
        panel.moves += 1;
    } else {
        ui.request_frame_at(until);
    }
}

/// A container on the text edge: the rows' fill hangs out of it, text
/// does not.
fn padded(ui: &mut Ui, id: Id, children: impl FnOnce(&mut Ui)) {
    let style = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::xy(bleed::CHROME, 0.0))
        .align(Align::Start, Align::Center);
    ui.container(id, &style, children);
}

/// A suggestion of consolidation as a quiet card: what it would do, the
/// fact, why, and Accept or Reject.
fn suggest(
    ui: &mut Ui,
    styles: &Styles,
    look: &Look,
    panel: &Panel,
    at: u64,
    s: &Suggestion,
    out: &mut Out,
) {
    let busy = panel.busy.contains(&s.id);
    let card = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::all(bleed::CHROME))
        .gap(space::S4)
        .radius(radius::BLOCK)
        .fill(Paint::indexed(role::FILL_1));
    ui.group(
        Id::new("suggestion").with(at),
        Role::Group,
        &s.title,
        &card,
        |ui| {
            ui.label(Id::new("title"), &s.title, &look.label, false);
            ui.label(Id::new("text"), &s.text, &look.prose, true);
            if !s.reason.is_empty() {
                ui.label(Id::new("why"), &s.reason, &look.label, true);
            }
            let buttons = Style::row()
                .size(Sizing::GROW, Sizing::FIT)
                .gap(space::S8)
                .padding(Edges {
                    top: space::S4,
                    ..Edges::default()
                });
            ui.container(Id::new("decide"), &buttons, |ui| {
                let accept = Button::new(ButtonKind::Secondary, "Accept").enabled(!busy);
                if button(ui, styles, None, Id::new("accept"), accept) {
                    out.send = Some(decide(s, true));
                }
                let reject = Button::new(ButtonKind::Ghost, "Reject").enabled(!busy);
                if button(ui, styles, None, Id::new("reject"), reject) {
                    out.send = Some(decide(s, false));
                }
            });
            if let Some((_, told)) = panel.told.as_ref().filter(|(id, _)| *id == s.id) {
                told_line(ui, look, told, false);
            }
        },
    );
}

fn decide(s: &Suggestion, accept: bool) -> Send {
    Send {
        kind: if accept { Kind::Accept } else { Kind::Reject },
        act: MemoryAct::Decide {
            id: Arc::clone(&s.id),
            accept,
        },
        id: Arc::clone(&s.id),
        text: String::new(),
        generation: 0,
    }
}

/// What became of a change, under what it was about.
fn told_line(ui: &mut Ui, look: &Look, told: &Told, pad: bool) {
    let style = if told.uncertain {
        &look.label
    } else {
        &look.danger
    };
    if pad {
        padded(ui, Id::new("told"), |ui| {
            ui.label(Id::new("t"), &told.text, style, true);
        });
    } else {
        ui.label(Id::new("told"), &told.text, style, true);
    }
}

/// The levels a fact may move to from a panel: the project of the
/// session or the page, the machine, and in a session's panel the
/// session, less the fact's own.
fn levels(fact: &Fact, project: bool, session: bool) -> Vec<&'static str> {
    let mut levels = Vec::with_capacity(3);
    if project {
        levels.push(LEVEL_PROJECT);
    }
    levels.push(LEVEL_MACHINE);
    if session {
        levels.push(LEVEL_SESSION);
    }
    levels.retain(|l| *l != fact.level);
    levels
}

fn level_label(level: &str) -> &'static str {
    match level {
        LEVEL_PROJECT => "Move to project",
        LEVEL_SESSION => "Move to this session",
        _ => "Move to machine",
    }
}

/// One fact: its text, its second line, and its actions.
#[allow(clippy::too_many_arguments)] // the pieces of one row
#[allow(clippy::too_many_lines)] // one row, in order
fn fact_row(
    ui: &mut Ui,
    styles: &Styles,
    look: &Look,
    marks: &mut Vec<Mark>,
    panel: &mut Panel,
    (at, row): (usize, &MemoryRow),
    place: &Place,
    out: &mut Out,
) {
    let fact = &row.fact;
    let id = Id::new("fact").with(key(&fact.id));
    if panel.edit.as_ref().is_some_and(|e| *e.id == *fact.id) {
        if let Some(edit) = panel.edit.as_mut()
            && edit.orphaned
        {
            edit.orphaned = false;
            edit.focus = true;
        }
        ui.scope(id, |ui| field(ui, look, panel, out));
        return;
    }
    let gone = row.gone != Gone::No;
    let busy = panel.busy.contains(fact.id.as_str());
    let node = ui.scoped(id);
    let menu_open = panel.moving.as_ref().is_some_and(|m| *m.id == *fact.id);
    // the actions show under the pointer, with the keyboard on the row or
    // one of its buttons, and while the row's menu is open
    let within = ui
        .rect(id)
        .zip(ui.input().pointer)
        .is_some_and(|(rect, at)| rect.contains(at));
    let actionable = !gone && !busy;
    let posed = panel.posed.as_deref() == Some(fact.id.as_str());
    let wanted = within || menu_open || posed || ui.focused() == Some(node);
    let style = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::xy(bleed::CHROME, space::S2))
        .radius(radius::CONTROL)
        .align(Align::Start, Align::Start)
        .cursor(if gone || busy {
            ev_host::Cursor::Arrow
        } else {
            ev_host::Cursor::IBeam
        });
    let mut pick = None;
    let response = ui.control(id, Role::ListItem, &fact.text, &style, |ui, _| {
        // optical: 3 above and below center the 22-point first line on
        // the 28-point buttons beside it; no step of the scale does
        let text = Style::column()
            .size(Sizing::GROW, Sizing::FIT)
            .padding(Edges {
                top: 3.0,
                bottom: 3.0,
                ..Edges::default()
            });
        ui.container(Id::new("words"), &text, |ui| {
            let faint = gone || busy;
            let ink = if faint {
                &look.faint_prose
            } else {
                &look.prose
            };
            match panel.inline.rows.get(at) {
                Some(spans) if !spans.ranges.is_empty() => {
                    let styles = if faint { &spans.faint } else { &spans.styles };
                    ui.label_styled(Id::new("t"), &row.words, ink, (&spans.ranges, styles), true);
                }
                _ => ui.label(Id::new("t"), &row.words, ink, true),
            }
            let recover = match &row.recover {
                Recover::None => None,
                Recover::Restore => Some("Restore"),
                Recover::UndoMerge { .. } => Some("Undo"),
            };
            if !row.note.is_empty() || recover.is_some() {
                // the way back is a word of the line, not a control: the
                // line keeps the label role's height
                let line = Style::row()
                    .size(Sizing::GROW, Sizing::FIT)
                    .gap(space::S8)
                    .align(Align::Start, Align::Start);
                ui.container(Id::new("note"), &line, |ui| {
                    // where the session met the fact jumps there; the
                    // rest of the note follows it as one run of words
                    if place.session && !row.link.is_empty() {
                        let run = Style::row()
                            .size(Sizing::FIT, Sizing::FIT)
                            .align(Align::Start, Align::Start);
                        ui.container(Id::new("met-run"), &run, |ui| {
                            // quiet at rest: the link's ink only shows
                            // where the reader points or the keyboard is
                            if link(ui, look, Id::new("met"), row.link, (true, true)) {
                                pick = Some(Pick::Jump);
                            }
                            let rest = row.note.get(row.link.len()..).unwrap_or_default();
                            if !rest.is_empty() {
                                ui.label(Id::new("t"), rest, &look.note, true);
                            }
                        });
                    } else if !row.note.is_empty() {
                        ui.label(Id::new("t"), &row.note, &look.note, true);
                    }
                    if let Some(label) = recover
                        && link(ui, look, Id::new("recover"), label, (!busy, false))
                    {
                        pick = Some(Pick::Recover);
                    }
                });
            }
            if let Some((_, told)) = panel.told.as_ref().filter(|(told, _)| **told == *fact.id) {
                told_line(ui, look, told, false);
            }
        });
        let room = Style::row()
            .size(Sizing::Fixed(3.0 * height::CONTROL), Sizing::FIT)
            .align(Align::End, Align::Start);
        ui.container(Id::new("actions"), &room, |ui| {
            let focused = ui.focused();
            let in_row = ["edit", "move", "forget"]
                .into_iter()
                .any(|name| focused == Some(ui.scoped(Id::new(name))));
            let visible = actionable && (wanted || in_row);
            if !visible {
                return;
            }
            if ghost_icon(ui, marks, Id::new("edit"), "Edit", Icon::Pencil, false) {
                pick = Some(Pick::Edit);
            }
            if ghost_icon(
                ui,
                marks,
                Id::new("move"),
                "Move to",
                Icon::ArrowRight,
                menu_open,
            ) {
                pick = Some(Pick::Move);
            }
            if ghost_icon(ui, marks, Id::new("forget"), "Forget", Icon::X, false) {
                pick = Some(Pick::Forget);
            }
        });
    });
    if response.clicked && pick.is_none() && !gone && !busy {
        pick = Some(Pick::Edit);
    }
    if menu_open {
        // in the scope the arrow was declared in, which places the menu
        ui.scope(id, |ui| {
            ui.scope(Id::new("actions"), |ui| {
                move_menu(ui, styles, panel, row, out);
            });
        });
    }
    match pick {
        Some(Pick::Edit) => panel.start(fact.id.as_str().into(), &fact.text),
        Some(Pick::Move) => {
            if menu_open {
                panel.moving = None;
            } else {
                let levels = levels(fact, !panel.snap.project.is_empty(), place.session);
                let items = levels
                    .iter()
                    .map(|level| Item {
                        label: level_label(level),
                        key: String::new(),
                        enabled: true,
                    })
                    .collect();
                panel.moving = Some(Moving {
                    id: fact.id.as_str().into(),
                    items,
                    levels,
                    cursor: Cell::new(0),
                });
            }
            panel.moves += 1;
        }
        Some(Pick::Forget) => {
            out.send = Some(Send {
                kind: Kind::Forget,
                act: MemoryAct::Forget {
                    fact: Arc::clone(fact),
                },
                id: fact.id.as_str().into(),
                text: String::new(),
                generation: 0,
            });
        }
        Some(Pick::Recover) => {
            let (kind, act) = match &row.recover {
                Recover::Restore => (
                    Kind::Restore,
                    MemoryAct::Restore {
                        fact: Arc::clone(fact),
                    },
                ),
                Recover::UndoMerge { fact: into, merged } => (
                    Kind::UndoMerge,
                    MemoryAct::UndoMerge {
                        fact: Arc::clone(into),
                        merged: Arc::clone(merged),
                    },
                ),
                Recover::None => return,
            };
            out.send = Some(Send {
                kind,
                act,
                id: fact.id.as_str().into(),
                text: String::new(),
                generation: 0,
            });
        }
        Some(Pick::Jump) => out.jump = Some(fact.id.as_str().into()),
        None => {}
    }
}

/// What a click in a row chose.
#[derive(Copy, Clone)]
enum Pick {
    Edit,
    Move,
    Forget,
    Recover,
    /// The words that say where the session met the fact.
    Jump,
}

/// The "Move to" menu under a row's arrow.
fn move_menu(ui: &mut Ui, styles: &Styles, panel: &mut Panel, row: &MemoryRow, out: &mut Out) {
    let Some(moving) = panel.moving.as_ref() else {
        return;
    };
    let trigger = Id::new("move");
    let menu = viewmenu::menu(ui, styles, trigger, &moving.items, &moving.cursor);
    if let Some(level) = menu.pick.and_then(|at| moving.levels.get(at).copied()) {
        out.send = Some(Send {
            kind: Kind::Move,
            act: MemoryAct::Move {
                fact: Arc::clone(&row.fact),
                level,
                project: Arc::clone(&panel.snap.project),
            },
            id: row.fact.id.as_str().into(),
            text: String::new(),
            generation: 0,
        });
        panel.moving = None;
        panel.moves += 1;
    } else if menu.dismissed {
        panel.moving = None;
        panel.moves += 1;
    }
}

/// A word of a note line that acts when clicked (Restore, Undo): the
/// label role in the link's ink, underlined under the pointer, as tall
/// as the line. A word that cannot act now is in the faint ink. A
/// `quiet` one (where the session met the fact, which every such row
/// says) is in the faint ink too until the pointer or the keyboard is
/// on it. Whether it was clicked.
fn link(ui: &mut Ui, look: &Look, id: Id, label: &str, (enabled, quiet): (bool, bool)) -> bool {
    if !enabled {
        ui.label(id, label, &look.note, false);
        return false;
    }
    let style = Style::row().size(Sizing::FIT, Sizing::FIT);
    ui.control(id, Role::Button, label, &style, |ui, response| {
        let ink = if response.hovered {
            &look.link_hover
        } else if quiet && !response.focused {
            &look.note
        } else {
            &look.link
        };
        ui.label(Id::new("t"), label, ink, false);
    })
    .clicked()
}

/// The fact just forgotten, with Undo, for 10 seconds.
fn forgot_line(ui: &mut Ui, look: &Look, panel: &Panel, out: &mut Out) {
    let Some(forgot) = &panel.forgot else {
        return;
    };
    let busy = panel.busy.contains(forgot.fact.id.as_str());
    let line = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::xy(bleed::CHROME, 0.0))
        .gap(space::S8)
        .align(Align::Start, Align::Center);
    ui.container(Id::new("forgot"), &line, |ui| {
        // Undo follows the words; the words give way to it when the line
        // is short of room
        let words = Style::row()
            .size(Sizing::FIT, Sizing::FIT)
            .align(Align::Start, Align::Center);
        ui.container(Id::new("words"), &words, |ui| {
            ui.label_truncated(Id::new("t"), &forgot.line, &look.note);
        });
        if link(
            ui,
            look,
            Id::new("undo"),
            "Undo",
            (!busy && forgot.verified, false),
        ) {
            out.send = Some(Send {
                kind: Kind::Undo,
                act: MemoryAct::Restore {
                    fact: Arc::clone(&forgot.fact),
                },
                id: forgot.fact.id.as_str().into(),
                text: String::new(),
                generation: 0,
            });
        }
    });
    if !forgot.verified {
        padded(ui, Id::new("undo-verification"), |ui| {
            ui.label(Id::new("t"), UNDO_VERIFY_NOTE, &look.label, true);
        });
    }
    let id: &str = &forgot.fact.id;
    if let Some((_, told)) = panel.told.as_ref().filter(|(told, _)| **told == *id) {
        told_line(ui, look, told, true);
    }
}

/// The field of a fact, in place: Return saves, Escape closes it and
/// keeps its text for the next opening.
fn field(ui: &mut Ui, look: &Look, panel: &mut Panel, out: &mut Out) {
    let Some(edit) = panel.edit.as_mut() else {
        return;
    };
    let mut style = TextFieldStyle::from_theme(ui.theme());
    style.text = look.prose;
    style.placeholder = TextStyle {
        paint: Paint::indexed(role::TEXT_2),
        ..look.prose
    };
    style.fill = Some(Paint::indexed(role::BG));
    field_edge(&mut style);
    style.padding = Edges::xy(bleed::CHROME, 3.0);
    style.radius = radius::CONTROL;
    style.min_lines = 1;
    style.max_lines = 6;
    style.caret = Paint::indexed(role::TEXT);
    let column = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .gap(space::S4);
    let mut done = None;
    ui.container(Id::new("field-box"), &column, |ui| {
        if std::mem::take(&mut edit.focus) {
            ui.focus(Id::new("field"));
        }
        let response = ui.text_field(Id::new("field"), &mut edit.state, PLACEHOLDER, &style);
        if response.submitted && !edit.saving {
            done = Some(true);
        } else if response.escaped {
            done = Some(false);
        }
        let hint = if edit.saving { "Saving" } else { HINT };
        padded(ui, Id::new("hint"), |ui| {
            ui.label(Id::new("t"), hint, &look.label, false);
        });
        if let Some(note) = &edit.note {
            told_line(ui, look, note, true);
        }
    });
    match done {
        Some(true) => {
            let text = edit
                .state
                .text()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            let id = Arc::clone(&edit.id);
            let unchanged = panel
                .snap
                .rows
                .iter()
                .find(|r| *r.fact.id == *id)
                .is_some_and(|r| r.fact.text == text);
            if text.is_empty() || (unchanged && !id.is_empty()) {
                panel.edit = None;
                panel.moves += 1;
                return;
            }
            let generation = edit.generation;
            let send = if id.is_empty() {
                Send {
                    kind: Kind::Remember,
                    act: MemoryAct::Remember { text: text.clone() },
                    id,
                    text,
                    generation,
                }
            } else {
                let Some(fact) = panel
                    .snap
                    .rows
                    .iter()
                    .find(|r| *r.fact.id == *id)
                    .map(|r| Arc::clone(&r.fact))
                    .or_else(|| edit.target.clone())
                else {
                    edit.note = Some(Told { text: "This fact is missing from the current report. Your text is kept; refresh before saving.".into(), uncertain: false });
                    return;
                };
                Send {
                    kind: Kind::Edit,
                    act: MemoryAct::Edit {
                        fact,
                        text: text.clone(),
                    },
                    id,
                    text,
                    generation,
                }
            };
            out.send = Some(send);
        }
        Some(false) => panel.cancel(),
        None => {}
    }
}

#[path = "memory_lifecycle.rs"]
mod lifecycle;

#[cfg(test)]
#[path = "memory_binding_tests.rs"]
mod binding_tests;

#[cfg(test)]
#[path = "memory_lifecycle_tests.rs"]
mod lifecycle_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn fact(id: &str, text: &str) -> Arc<Fact> {
        Arc::new(Fact {
            id: id.into(),
            level: LEVEL_SESSION.into(),
            text: text.into(),
            ..Fact::default()
        })
    }

    fn send(kind: Kind, id: &str, text: &str, generation: u64) -> Send {
        Send {
            kind,
            act: MemoryAct::Remember { text: text.into() },
            id: id.into(),
            text: text.into(),
            generation,
        }
    }

    #[test]
    fn an_answer_acts_on_the_field_that_sent_it_and_keeps_newer_text() {
        let mut panel = Panel::default();
        panel.start_remember();
        let first = panel.edit.as_ref().map_or(0, |e| e.generation);
        if let Some(edit) = panel.edit.as_mut() {
            edit.state.set_text("fact A");
        }
        let ticket = panel.track(&send(Kind::Remember, "", "fact A", first));
        // the reader typed more while it was out
        if let Some(edit) = panel.edit.as_mut() {
            edit.state.set_text("fact A!");
        }
        let told = panel.answered(&ticket, Ok(Some(fact("f1", "fact A"))), "this session");
        assert_eq!(told.as_deref(), Some("Remembered for this session"));
        let edit = panel.edit.as_ref().expect("the field stays open");
        assert_eq!((edit.state.text(), edit.saving), ("fact A!", false));
        // an answer nobody waits for is dropped
        assert_eq!(panel.answered(&ticket, Ok(None), "this session"), None);
    }

    #[test]
    fn an_uncertain_end_keeps_the_text_and_says_it_may_have_been_saved() {
        let mut panel = Panel::default();
        panel.start_remember();
        let generation = panel.edit.as_ref().map_or(0, |e| e.generation);
        if let Some(edit) = panel.edit.as_mut() {
            edit.state.set_text("fact A");
        }
        let ticket = panel.track(&send(Kind::Remember, "", "fact A", generation));
        let lost = RequestError::Uncertain("connection reset".into());
        assert_eq!(panel.answered(&ticket, Err(lost), "this session"), None);
        let edit = panel.edit.as_ref().expect("the field stays open");
        assert_eq!(edit.state.text(), "fact A");
        let note = edit.note.as_ref().expect("a note");
        assert!(note.uncertain && note.text.contains("may have been saved"));
    }

    #[test]
    fn escape_keeps_the_text_until_the_reader_leaves() {
        let mut panel = Panel::default();
        panel.start_remember();
        if let Some(edit) = panel.edit.as_mut() {
            edit.state.set_text("half a thought");
        }
        panel.cancel();
        panel.start_remember();
        assert_eq!(
            panel.edit.as_ref().map(|e| e.state.text().to_owned()),
            Some("half a thought".to_owned())
        );
        panel.cancel();
        // the reader leaves: a watch would end here
        panel.drafts.clear();
        panel.start_remember();
        assert_eq!(panel.edit.as_ref().map(|e| e.state.text()), Some(""));
    }
}
