//! The feed's rows: a session snapshot's tree of rows as a `RowList` for a
//! surface, and the regions that changed as the surface's `Change`s.
//!
//! **Folds.** The data plane gives every row a default (`Row::fold`); the
//! reader's own choices are [`Folds`]: the rows they opened although they
//! default to closed, and the rows they closed although they default to
//! open. That is the shape the records keep, and it stays right when a
//! default changes. The surface does the hiding: [`FeedTab`] mirrors the
//! outcome into `Surface::set_folded`, keyed by row id.
//!
//! **Hidden until asked.** A long tool result arrives as a preview chunk
//! and `more` chunks, and a long diff as chunks. The `more` chunks report
//! one level deeper to the surface than they are, and their first chunk
//! defaults to folded, so the surface hides them with no code of its own;
//! "Show full output" opens that first chunk's fold. A chunk that is the
//! first of its result and is full (15 lines of output) is the only one
//! that can have more after it, so a painter knows whether to offer the
//! affordance from its own row; a diff's first chunk is told by looking
//! one row ahead ([`FeedRow::more_after`]).
//!
//! [`FeedTab`]: super::view::FeedTab

use std::sync::Arc;
#[cfg(feature = "probe")]
use std::sync::atomic::{AtomicU64, Ordering};

use ev_live::row::NoteKind;
use ev_live::row::model::{BlockKind, DiffChunk, DiffKind, OutputKind, Role, ToolState};
use ev_live::{Change as LiveChange, Fold, Row as LiveRow, RowBody, Tree};
use ev_ui::surface::{Change, Row, RowList};
use rustc_hash::{FxHashMap, FxHashSet};

use super::clip::{Clip, ClipKind, Clips};

mod waits;
#[cfg(test)]
mod waits_tests;
use super::search::{Found, Look};
pub(crate) use waits::{Action, Cards, Waits};
pub use waits::{Card, Phase};

/// Lines of an output chunk that can be followed by another: the
/// preview's size (`ev_live::row::detail::PREVIEW_LINES`).
const FULL_PREVIEW: u32 = 15;

#[cfg(feature = "probe")]
thread_local! {
    static READ_HERE: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// How many row reads of any list the calling thread has made since it
/// started. A test reads it on the window's thread before and after
/// frames to count the rows the UI thread fetched, whatever a worker
/// fetched meanwhile.
#[cfg(feature = "probe")]
pub fn rows_read_here() -> u64 {
    READ_HERE.with(std::cell::Cell::get)
}

/// What the reader chose differently from the defaults, by row id.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Folds {
    /// Rows open although they default to closed.
    pub expanded: FxHashSet<u64>,
    /// Rows closed although they default to open.
    pub collapsed: FxHashSet<u64>,
}

impl Folds {
    /// Whether the row is open given its default.
    pub fn is_open(&self, id: u64, default: Fold) -> bool {
        match default {
            Fold::None => false,
            Fold::Open => !self.collapsed.contains(&id),
            Fold::Closed => self.expanded.contains(&id),
        }
    }

    /// These folds with `id` opened or closed, or `None` when it already
    /// is.
    #[must_use]
    pub fn with(&self, id: u64, default: Fold, open: bool) -> Option<Self> {
        if default == Fold::None || self.is_open(id, default) == open {
            return None;
        }
        let mut next = self.clone();
        // an override is only what differs from the default
        let (set, other) = if default == Fold::Open {
            (&mut next.collapsed, &mut next.expanded)
        } else {
            (&mut next.expanded, &mut next.collapsed)
        };
        other.remove(&id);
        if open == (default == Fold::Open) {
            set.remove(&id);
        } else {
            set.insert(id);
        }
        Some(next)
    }
}

/// What the row after a row is, as far as the row's painter cares.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum Next {
    #[default]
    Other,
    /// A block of the same user message.
    User,
    /// A later chunk of a code block.
    CodeMore,
    /// A later chunk of a tool result.
    OutputMore,
    /// A later chunk of a diff.
    DiffMore,
}

impl Next {
    fn of(body: &RowBody) -> Self {
        match body {
            RowBody::Text(t) if t.role == Role::User && !t.opens => Self::User,
            RowBody::Text(t) if matches!(t.kind, BlockKind::Code { first_line, .. } if first_line > 1) => {
                Self::CodeMore
            }
            RowBody::Output(o) if o.more => Self::OutputMore,
            RowBody::Diff(d) if d.more => Self::DiffMore,
            _ => Self::Other,
        }
    }
}

/// What the row before a row is, as far as the gap above the row cares:
/// the gaps of the feed read the kind of both neighbors (see
/// `paint::gap_above`). Four bits of the row's revision.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum Before {
    /// The row is the first of the list.
    #[default]
    Other,
    /// A block of a user message.
    User,
    /// A line said in Live Voice.
    Spoken,
    /// A block of an answer that is not a list item or a table row.
    Block,
    /// An item of a list in an answer.
    Item,
    /// A row of a table in an answer.
    Table,
    /// A tool call, a group, a thinking head.
    Call,
    /// An attached commentary heading.
    CommentaryHead,
    /// A block of commentary between activity rows.
    Commentary,
    /// What is nested under a call: its output, a diff, a test run, the
    /// text of a thought.
    Detail,
    /// A checklist between activity rows.
    Plan,
    /// A more deeply nested activity, before returning to a peer in the run.
    ActivityReturn,
    /// A card: an approval, a question, a note, a turn's header
    /// or end, the workspace line.
    Card,
}

impl Before {
    /// What a row is to the row that follows it.
    fn of(row: &LiveRow) -> Self {
        match &*row.body {
            RowBody::Text(t) if t.role == Role::User => Self::User,
            RowBody::Text(t) if t.role == Role::Answer => match t.kind {
                BlockKind::ListItem { .. } => Self::Item,
                BlockKind::TableRow { .. } => Self::Table,
                _ => Self::Block,
            },
            // A nested lead belongs to the disclosure. Later paragraphs
            // keep the normal pause before the next tool.
            RowBody::Text(t) if t.role == Role::Note && row.depth > 2 && t.opens => {
                Self::CommentaryHead
            }
            RowBody::Text(t) if t.role == Role::Note => Self::Commentary,
            RowBody::Text(t) if matches!(t.role, Role::Said | Role::Voice) => Self::Spoken,
            RowBody::Text(_)
            | RowBody::Output(_)
            | RowBody::Diff(_)
            | RowBody::Tests(_)
            | RowBody::TestFile(_)
            | RowBody::TestCase(_) => Self::Detail,
            RowBody::Group(g) if g.compact_off == g.compact_on => Self::CommentaryHead,
            RowBody::Tool(_) | RowBody::Child(_) | RowBody::Group(_) | RowBody::Thinking(_) => {
                Self::Call
            }
            // its text sits under it as a thought's does
            RowBody::Note(note) if matches!(note.kind, NoteKind::Automatic(_) | NoteKind::Mail) => {
                Self::Call
            }
            RowBody::Plan(_) => Self::Plan,
            _ => Self::Card,
        }
    }
}

/// A row as the surface and its painter see it. The painter reads the
/// row and these facts about its neighbors, so rows that join (the
/// blocks of a user's bubble, the chunks of a code block) draw their
/// edges without the surface knowing; `FeedList` widens the regions it
/// hands the surface by one row on each side so a neighbor that changed
/// prepares again.
#[derive(Clone)]
#[allow(clippy::struct_excessive_bools)] // independent facts of one row
pub struct FeedRow {
    row: LiveRow,
    open: bool,
    default: Fold,
    before: Before,
    next: Next,
    clip: Option<Clip>,
    found: Option<Found>,
    /// What answering the pending approval asks of the reader and that it
    /// is on its way, one fact a line.
    note: Option<Arc<str>>,
    action: Action,
    wait_revision: u32,
    /// How many times the row's pictures asked for it to paint again.
    bump: u32,
    /// What the window is doing about the card of an `AsyncQuestion` row.
    card: Option<Card>,
    /// The row shows its source instead of its drawing (a diagram).
    source: bool,
    /// The child session of a `Child` row is open in place.
    inline: bool,
    /// The pointer is on the turn this row ends.
    pointed: bool,
    /// Where a finished file change starts in the new file: the first
    /// changed line of its diff, which follows the call. The old viewer
    /// shows it after the path.
    edit_line: Option<u32>,
    pub(super) agent_names: Option<Arc<AgentNames>>,
    /// the preceding heading already shows this plain note in full.
    lead: bool,
}

impl FeedRow {
    /// The row's content.
    pub fn body(&self) -> &RowBody {
        &self.row.body
    }

    /// The row's id in the data plane.
    pub fn row_id(&self) -> u64 {
        self.row.id.0
    }

    /// The row's nesting in the transcript, which indents it.
    pub fn nesting(&self) -> u8 {
        self.row.depth
    }

    pub(super) fn hidden_lead(&self) -> bool {
        self.lead && self.found.is_none()
    }

    /// The row is open: its default, unless the reader chose.
    pub fn open(&self) -> bool {
        self.open
    }

    /// What the row folds to by default; `Fold::None` for a row that does
    /// not fold.
    pub fn default_fold(&self) -> Fold {
        self.default
    }

    /// The row can fold.
    pub fn foldable(&self) -> bool {
        self.default != Fold::None
    }

    /// The row before this one is a block of the same user message.
    pub fn prev_user(&self) -> bool {
        self.before == Before::User
            && !matches!(&*self.row.body, RowBody::Text(block) if block.opens)
    }

    /// What the row before this one is.
    pub fn before(&self) -> Before {
        self.before
    }

    /// The same row after a row of another kind, for painters' tests.
    #[cfg(any(test, feature = "probe"))]
    #[must_use]
    pub fn with_before(mut self, before: Before) -> Self {
        self.before = before;
        self
    }

    /// The line of the new file where a finished edit starts, for the
    /// call that made it.
    pub fn edit_line(&self) -> Option<u32> {
        self.edit_line
    }

    /// What follows the row.
    pub fn next(&self) -> Next {
        self.next
    }

    /// The pointer is on the turn this row ends, so its line shows.
    pub fn pointed(&self) -> bool {
        self.pointed
    }

    /// The same row with the pointer on its turn, for painters' tests.
    #[cfg(any(test, feature = "probe"))]
    #[must_use]
    pub fn with_pointer(mut self) -> Self {
        self.pointed = true;
        self
    }

    /// What answering the approval that waits asks of the reader.
    pub fn note(&self) -> Option<&Arc<str>> {
        self.note.as_ref()
    }

    /// A row with a note under its buttons, for painters' tests.
    #[cfg(any(test, feature = "probe"))]
    #[must_use]
    pub fn with_note(mut self, note: &str) -> Self {
        self.note = Some(note.into());
        let mut hasher = rustc_hash::FxHasher::default();
        std::hash::Hash::hash(note, &mut hasher);
        #[allow(clippy::cast_possible_truncation)] // a revision fingerprint
        {
            self.wait_revision = std::hash::Hasher::finish(&hasher) as u32;
        }
        self
    }

    /// What the window is doing about this row's question card.
    pub fn card(&self) -> Option<&Card> {
        self.card.as_ref()
    }

    /// whether this exact root wait offers its action to the reader.
    pub fn can_answer(&self) -> bool {
        self.action != Action::ReadOnly
    }

    /// its request was sent, but the exact journal target still waits.
    pub fn answering(&self) -> bool {
        self.action == Action::Busy
    }

    /// The search matches in the row's text, if it has any.
    pub fn found(&self) -> Option<&Found> {
        self.found.as_ref()
    }

    /// The row's place in a cut message, when it is in one.
    pub fn clip(&self) -> Option<&Clip> {
        self.clip.as_ref()
    }

    /// The id the reader's fold of this row is keyed by: the row's own,
    /// except for the cut row of a message, which answers for the
    /// message's first row.
    pub fn fold_key(&self) -> u64 {
        match &self.clip {
            Some(clip) if matches!(clip.kind, ClipKind::Cut { .. }) => clip.head,
            _ => self.row.id.0,
        }
    }

    /// A row built outside a list, for painters' tests.
    pub fn standalone(row: LiveRow, open: bool, prev_user: bool, next: Next) -> Self {
        let default = default_fold(&row, next, false, None);
        Self {
            row,
            open,
            default,
            before: if prev_user {
                Before::User
            } else {
                Before::Other
            },
            next,
            clip: None,
            found: None,
            note: None,
            action: Action::Ready,
            pointed: false,
            wait_revision: 0,
            card: None,
            bump: 0,
            source: false,
            inline: false,
            edit_line: None,
            lead: false,
            agent_names: None,
        }
    }

    /// A row that shows its source instead of its drawing, for painters'
    /// tests.
    #[cfg(any(test, feature = "probe"))]
    #[must_use]
    pub fn showing_source(mut self) -> Self {
        self.source = true;
        self
    }

    /// Whether the child session of a `Child` row is open in place.
    pub fn inline(&self) -> bool {
        self.inline
    }

    /// Whether the row shows its source instead of its drawing.
    pub fn source(&self) -> bool {
        self.source
    }

    /// A mermaid block's text, while it shows as a diagram and not as its
    /// source: what a pose and the expanded view are made from.
    pub(crate) fn mermaid_text(&self) -> Option<&std::sync::Arc<str>> {
        let ev_live::RowBody::Text(block) = self.body() else {
            return None;
        };
        let mermaid = matches!(
            &block.kind,
            ev_live::row::model::BlockKind::Diagram { lang } if &**lang == "mermaid"
        );
        (mermaid && !self.source()).then_some(&block.text)
    }

    /// A row with search matches, for painters' tests.
    #[cfg(any(test, feature = "probe"))]
    #[must_use]
    pub fn found_in(mut self, look: &Look) -> Self {
        self.found = Found::of(look, self.row.id.0);
        self
    }
}

/// The fold a row defaults to: the one function that decides it. An
/// activity group carries both its defaults (`GroupHead::compact_on` and
/// `compact_off`), and the product's viewer-wide Compact setting picks
/// one. Otherwise the data plane's word (`Row::fold`) comes first, and
/// the first chunk of a result that goes on defaults to closed (closed
/// hides the chunks after it): a process surface's preview that leaves
/// bytes out is the first of those too.
pub fn default_fold(row: &LiveRow, next: Next, compact: bool, clip: Option<&Clip>) -> Fold {
    match &*row.body {
        // the cut row of a message folds the tail that follows it
        _ if clip.is_some_and(|c| matches!(c.kind, ClipKind::Cut { .. })) => {
            if clip.is_some_and(|c| c.open_by_default) {
                Fold::Open
            } else {
                Fold::Closed
            }
        }
        RowBody::Group(g) => {
            if compact {
                g.compact_on
            } else {
                g.compact_off
            }
        }
        _ if row.fold != Fold::None => row.fold,
        RowBody::Note(note) if note.kind == NoteKind::Mail && !note.detail.is_empty() => {
            Fold::Closed
        }
        RowBody::Output(o) if o.preview && o.lines >= FULL_PREVIEW => Fold::Closed,
        RowBody::Output(o)
            if o.kind == OutputKind::Terminal && o.preview && next == Next::OutputMore =>
        {
            Fold::Closed
        }
        RowBody::Diff(d) if d.hidden > 0 => Fold::Closed,
        _ => Fold::None,
    }
}

/// The line of the new file where the change of a finished `edit_file` or
/// `write_file` call starts, read from the first diff chunk that follows
/// the call, as the old viewer reads the call's hunks: the first hunk's
/// start (a hunk that adds nothing starts one line on), counted on over
/// context lines, up to the first line added or removed. A diff the
/// server did not number (a replacement built from the call) starts at 1.
/// This is display-only: editor targets take their line from recorded
/// diff facts, not from the synthetic replacement preview.
fn edit_line(call: &LiveRow, after: Option<&LiveRow>) -> Option<u32> {
    let RowBody::Tool(tool) = &*call.body else {
        return None;
    };
    if !matches!(&*tool.name, "edit_file" | "write_file")
        || tool.state != ToolState::Done
        || tool.hint.is_empty()
        || tool.path_hint_line.is_some()
    {
        return None;
    }
    let RowBody::Diff(diff) = &*after?.body else {
        return None;
    };
    Some(first_changed_line(diff).unwrap_or(1))
}

fn first_changed_line(diff: &DiffChunk) -> Option<u32> {
    let mut at = 1;
    for line in diff.lines.iter() {
        match line.kind {
            DiffKind::Hunk => {
                // "@@ -a,b +c,d @@": the new side's start and length
                let text = diff.line_text(line);
                let (start, length) = text
                    .split(" +")
                    .nth(1)
                    .and_then(|s| s.split(" @@").next())
                    .map(|s| s.split_once(',').unwrap_or((s, "1")))
                    .and_then(|(c, d)| Some((c.parse::<u32>().ok()?, d.parse::<u32>().ok()?)))?;
                at = if length == 0 { start + 1 } else { start };
            }
            DiffKind::Context => at = line.new.saturating_add(1),
            DiffKind::Added | DiffKind::Removed => return Some(at.max(1)),
        }
    }
    None
}

/// Later chunks of a result sit one level deeper for the surface.
fn hidden_chunk(body: &RowBody) -> bool {
    match body {
        RowBody::Output(o) => o.more,
        RowBody::Diff(d) => d.more,
        _ => false,
    }
}

/// Resolved titles of the targets in this feed, not a directory snapshot.
/// Missing entries paint the short ID.
#[derive(Default)]
pub(crate) struct AgentNames {
    titles: FxHashMap<ev_live::SessionKey, FxHashMap<ev_live::SessionKey, Arc<str>>>,
}

impl AgentNames {
    pub(super) fn title(
        &self,
        parent: &ev_live::SessionKey,
        child: &ev_live::SessionKey,
    ) -> Option<&Arc<str>> {
        self.titles.get(parent)?.get(child)
    }

    pub(super) fn insert(
        &mut self,
        parent: &ev_live::SessionKey,
        child: &ev_live::SessionKey,
        title: &Arc<str>,
    ) {
        self.titles
            .entry(parent.clone())
            .or_default()
            .insert(child.clone(), Arc::clone(title));
    }

    pub(super) fn len(&self) -> usize {
        self.titles.values().map(FxHashMap::len).sum()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.titles.is_empty()
    }
}

pub(super) fn agent_name<'a>(
    names: Option<&'a AgentNames>,
    parent: &ev_live::SessionKey,
    child: &'a ev_live::SessionKey,
) -> &'a str {
    names
        .and_then(|names| names.title(parent, child))
        .map_or_else(|| super::view::short(&child.id), AsRef::as_ref)
}

impl Row for FeedRow {
    fn id(&self) -> u64 {
        self.row.id.0
    }

    fn rev(&self) -> u32 {
        // the data plane raises `rev` whenever a body changes; the fold
        // state, the chunks ahead and the cut are more bits of what the
        // painter draws
        let rev = self.row.rev.wrapping_mul(256)
            | u32::from(self.open)
            | ((self.before as u32) << 1)
            | ((self.next as u32) << 5);
        let rev = match self.edit_line {
            Some(line) => rev.wrapping_mul(0x9E37_79B1) ^ line,
            None => rev,
        };
        let rev = rev.wrapping_mul(0x2545_F491) ^ self.wait_revision ^ ((self.action as u32) << 11);
        let rev = rev.wrapping_mul(0x1656_67B1)
            ^ self.bump.wrapping_mul(0x9E37_79B9)
            ^ (u32::from(self.source) << 7)
            ^ (u32::from(self.inline) << 8)
            ^ (u32::from(self.pointed) << 9);
        let rev = rev ^ (u32::from(self.lead) << 10);
        let rev = match &self.found {
            Some(found) => rev.wrapping_mul(0xC2B2_AE35) ^ found.print(),
            None => rev,
        };
        match &self.clip {
            None => rev,
            Some(clip) => {
                let (kind, lines, hidden) = match clip.kind {
                    ClipKind::Cut { lines, hidden } => (1u32, lines, hidden),
                    ClipKind::Tail => (2, 0, 0),
                };
                let bits =
                    kind | (u32::from(clip.last) << 2) | (u32::from(clip.open_by_default) << 3);
                rev.wrapping_mul(0x9E37_79B1)
                    ^ bits.wrapping_mul(0x85EB_CA6B)
                    ^ lines.wrapping_mul(0xC2B2_AE35)
                    ^ hidden.rotate_left(13)
            }
        }
    }

    fn depth(&self) -> u8 {
        let tail = matches!(&self.clip, Some(c) if c.kind == ClipKind::Tail);
        self.row
            .depth
            .saturating_add(u8::from(hidden_chunk(&self.row.body) || tail))
    }
}

/// The fold of a row, as the surface and the reader's record see it.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct FoldAt {
    /// The row the surface folds.
    pub id: u64,
    /// What the reader's choice is keyed by (see [`FeedRow::fold_key`]).
    pub key: u64,
    /// What the row folds to by default.
    pub default: Fold,
    /// Whether it is open under the reader's folds.
    pub open: bool,
}

/// A session's rows and the folds of the reader.
#[derive(Clone)]
pub struct FeedList {
    rows: Tree<LiveRow>,
    folds: Arc<Folds>,
    /// The viewer-wide Compact setting: groups default to closed.
    compact: bool,
    /// The session was closed when the reader opened it, so its history
    /// was never opened: every turn defaults to one line.
    history_folded: bool,
    /// The messages that are cut.
    clips: Arc<Clips>,
    /// What a search found.
    look: Option<Look>,
    /// The rows whose pictures changed, and how often.
    bumps: Arc<FxHashMap<u64, u32>>,
    /// The rows that show their source instead of their drawing.
    sources: Arc<FxHashSet<u64>>,
    /// The `Child` rows whose child session is open in place.
    inline: Arc<FxHashSet<u64>>,
    /// The end of the turn the pointer is on.
    pointed: Option<u64>,
    /// only exact root targets offer actions; note text is presentation.
    waits: Arc<Waits>,
    pub(super) agent_names: Option<Arc<AgentNames>>,
    /// How many times a row fetch read the rows' storage, shared by the
    /// clones of a list: what a test asserts to show that fetching a row
    /// costs no more in a long transcript than in a short one.
    #[cfg(feature = "probe")]
    reads: Arc<AtomicU64>,
}

impl FeedList {
    /// A list over `rows` with the reader's `folds`.
    pub fn new(rows: Tree<LiveRow>, folds: Arc<Folds>) -> Self {
        Self {
            rows,
            folds,
            compact: false,
            history_folded: false,
            clips: Arc::default(),
            look: None,
            bumps: Arc::default(),
            sources: Arc::default(),
            inline: Arc::default(),
            pointed: None,
            waits: Arc::default(),
            agent_names: None,
            #[cfg(feature = "probe")]
            reads: Arc::default(),
        }
    }

    /// How many reads of the rows' storage fetching rows has made, over
    /// every clone of this list.
    #[cfg(feature = "probe")]
    pub fn reads(&self) -> u64 {
        self.reads.load(Ordering::Relaxed)
    }

    /// The row at `index`, counted as one read.
    fn read(&self, index: usize) -> Option<&LiveRow> {
        #[cfg(feature = "probe")]
        self.count_read();
        self.rows.get(index)
    }

    #[cfg(feature = "probe")]
    fn count_read(&self) {
        self.reads.fetch_add(1, Ordering::Relaxed);
        READ_HERE.with(|count| count.set(count.get() + 1));
    }

    /// Whether `other` shows its rows as this list does: the same folds,
    /// cuts, search, pictures, sources, sideways scrolls, note and
    /// settings, by pointer. Lists over other rows can agree.
    pub fn same_reader_state(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.folds, &other.folds)
            && Arc::ptr_eq(&self.clips, &other.clips)
            && Arc::ptr_eq(&self.bumps, &other.bumps)
            && Arc::ptr_eq(&self.sources, &other.sources)
            && Arc::ptr_eq(&self.inline, &other.inline)
            && self.pointed == other.pointed
            && self.compact == other.compact
            && self.history_folded == other.history_folded
            && Arc::ptr_eq(&self.waits, &other.waits)
            && match (&self.agent_names, &other.agent_names) {
                (None, None) => true,
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                _ => false,
            }
            && match (&self.look, &other.look) {
                (None, None) => true,
                (Some(a), Some(b)) => Arc::ptr_eq(&a.set, &b.set) && a.current == b.current,
                _ => false,
            }
    }

    /// The same rows with the pointer on the turn that `end` ends.
    #[must_use]
    pub(crate) fn with_pointed(&self, end: Option<u64>) -> Self {
        Self {
            pointed: end,
            ..self.clone()
        }
    }

    /// The end of the turn the pointer is on.
    pub(crate) fn pointed(&self) -> Option<u64> {
        self.pointed
    }

    pub(crate) fn waits(&self) -> &Waits {
        &self.waits
    }

    pub(crate) fn with_waits(&self, mut waits: Waits) -> Option<Self> {
        if self.waits.same(&waits) {
            return None;
        }
        waits.revision = self.waits.revision.wrapping_add(1);
        Some(Self {
            waits: Arc::new(waits),
            ..self.clone()
        })
    }

    /// The same rows with the pictures of rows `ids` asked to paint
    /// again.
    #[must_use]
    pub fn with_bumped(&self, ids: &[u64]) -> Self {
        let mut bumps = (*self.bumps).clone();
        for id in ids {
            *bumps.entry(*id).or_default() += 1;
        }
        Self {
            bumps: Arc::new(bumps),
            ..self.clone()
        }
    }

    /// The same rows with the diagrams of `sources` showing their source.
    #[must_use]
    pub fn with_sources(&self, sources: Arc<FxHashSet<u64>>) -> Self {
        Self {
            sources,
            ..self.clone()
        }
    }

    /// The same rows with the child sessions of `inline` open in place.
    #[must_use]
    pub fn with_inline(&self, inline: Arc<FxHashSet<u64>>) -> Self {
        Self {
            inline,
            ..self.clone()
        }
    }

    /// The `Child` rows whose child is open in place.
    pub fn inline(&self) -> &Arc<FxHashSet<u64>> {
        &self.inline
    }

    /// The rows that show their source.
    pub fn sources(&self) -> &Arc<FxHashSet<u64>> {
        &self.sources
    }

    /// The same folds over newer rows.
    #[must_use]
    pub fn with_rows(&self, rows: Tree<LiveRow>) -> Self {
        Self {
            rows,
            ..self.clone()
        }
    }

    /// The same rows with other messages cut.
    #[must_use]
    pub fn with_clips(&self, clips: Arc<Clips>) -> Self {
        Self {
            clips,
            ..self.clone()
        }
    }

    /// What the row `id` paints of the search, as a number that differs
    /// when that does.
    pub(crate) fn found_print(&self, id: u64) -> Option<u32> {
        let found = Found::of(self.look.as_ref()?, id)?;
        Some(found.print())
    }

    /// The same rows painted with a search's matches (`None`: no search).
    #[must_use]
    pub fn with_look(&self, look: Option<Look>) -> Self {
        Self {
            look,
            ..self.clone()
        }
    }

    /// The messages that are cut.
    pub fn clips(&self) -> &Arc<Clips> {
        &self.clips
    }

    /// The same rows and folds under another Compact setting.
    #[must_use]
    pub fn with_compact(&self, compact: bool) -> Self {
        Self {
            compact,
            ..self.clone()
        }
    }

    /// The same rows with every turn defaulting to one line (or not).
    #[must_use]
    pub fn with_history_folded(&self, folded: bool) -> Self {
        Self {
            history_folded: folded,
            ..self.clone()
        }
    }

    /// Whether every turn defaults to one line.
    pub fn history_folded(&self) -> bool {
        self.history_folded
    }

    /// The rows.
    pub fn rows(&self) -> &Tree<LiveRow> {
        &self.rows
    }

    /// What the reader chose.
    pub fn folds(&self) -> &Arc<Folds> {
        &self.folds
    }

    /// The same rows under other folds.
    #[must_use]
    pub fn with_folds(&self, folds: Folds) -> Self {
        Self {
            folds: Arc::new(folds),
            ..self.clone()
        }
    }

    /// The row at `index` with what its painter reads of the rows beside
    /// it, except the row above: that is `Before::Other` until
    /// [`with_above`](Self::with_above) says.
    fn feed_row(&self, index: usize) -> Option<FeedRow> {
        #[cfg(feature = "probe")]
        self.count_read();
        let mut around = self
            .rows
            .range(index.saturating_sub(1)..index.saturating_add(2));
        let first = around.next()?;
        let row = if index == 0 { first } else { around.next()? };
        let after = around.next();
        let mut next = after.map_or(Next::Other, |r| Next::of(&r.body));
        let clip = self.clips.get(row.id.0).copied();
        let mut default = default_fold(row, next, self.compact, clip.as_ref());
        if self.history_folded && matches!(&*row.body, RowBody::Turn(_)) {
            default = Fold::Closed;
        }
        // a pending approval folds a long effect to a few lines, and a
        // click on the row shows all of it
        let mut note = None;
        let allowed = match &*row.body {
            RowBody::Approval(_) => self.waits.approval == Some(row.id),
            RowBody::Question(_) => self.waits.question == Some(row.id),
            _ => false,
        };
        let busy = allowed && self.waits.busy == Some(row.id);
        let card = match &*row.body {
            RowBody::AsyncQuestion(card) => Some(
                self.waits
                    .cards
                    .looks
                    .get(&*card.id)
                    .cloned()
                    .unwrap_or_default(),
            ),
            _ => None,
        };
        if let RowBody::Approval(a) = &*row.body
            && a.decision == ev_live::row::model::Decision::Pending
        {
            if allowed {
                if super::paint::ask::hidden_lines(a) > 0 {
                    default = Fold::Closed;
                }
                note.clone_from(&self.waits.note);
            } else {
                default = Fold::None;
            }
        }
        // a row of a cut message is open when the message is
        let open = match &clip {
            Some(c) => self.folds.is_open(c.head, c.default()),
            None => self.folds.is_open(row.id.0, default),
        };
        // a cut row that is closed ends its message: its bubble closes
        if matches!(&clip, Some(c) if matches!(c.kind, ClipKind::Cut { .. })) && !open {
            next = Next::Other;
        }
        Some(FeedRow {
            open,
            default,
            before: Before::Other,
            next,
            clip,
            found: self.look.as_ref().and_then(|l| Found::of(l, row.id.0)),
            note,
            action: if !allowed {
                Action::ReadOnly
            } else if busy {
                Action::Busy
            } else {
                Action::Ready
            },
            // a card paints again whenever the window's state of cards does
            wait_revision: if allowed || card.is_some() {
                self.waits.revision
            } else {
                0
            },
            card,
            bump: self.bumps.get(&row.id.0).copied().unwrap_or(0),
            source: self.sources.contains(&row.id.0),
            inline: self.inline.contains(&row.id.0),
            pointed: self.pointed == Some(row.id.0),
            edit_line: edit_line(row, after),
            agent_names: match &*row.body {
                RowBody::Tool(line) if line.agent_targets.is_some() => self.agent_names.clone(),
                _ => None,
            },
            lead: false,
            row: row.clone(),
        })
    }

    /// The row `row`, which is at `index`, with what the row shown at
    /// index `above` is to it.
    fn with_above(&self, mut row: FeedRow, above: Option<usize>) -> FeedRow {
        let Some(above) = above.and_then(|i| self.read(i)) else {
            return row;
        };
        let before = Before::of(above);
        let narrative = match row.body() {
            RowBody::Thinking(_) => true,
            RowBody::Group(group) => group.compact_off == group.compact_on,
            RowBody::Text(block) => block.role == Role::Note && block.opens,
            _ => false,
        };
        let depth = row.row.depth;
        let after_children = above.depth > depth
            && (matches!(
                before,
                Before::Plan
                    | Before::Call
                    | Before::Detail
                    | Before::Commentary
                    | Before::CommentaryHead
            ) || matches!(
                &*above.body,
                RowBody::Attachments(_) | RowBody::Originals(_)
            ));
        let after_heading = above.depth == depth
            && match &*above.body {
                RowBody::Group(group) => group.compact_off == group.compact_on,
                RowBody::Tool(_) => above.fold != Fold::None,
                _ => false,
            };
        // Start the next thought or commentary with the same pause whether
        // the preceding activity shows its heading or a nested result.
        row.before = if narrative && depth > 1 && (after_children || after_heading) {
            Before::ActivityReturn
        } else {
            before
        };
        row
    }

    /// The rows a click on the row at `index` changes: the row, and for
    /// the cut row of a message the rest of the message, whose last row
    /// carries "Show less" while it is open.
    pub fn span_at(&self, index: usize) -> std::ops::Range<usize> {
        let mut end = index + 1;
        let cut = self
            .rows
            .get(index)
            .and_then(|r| self.clips.get(r.id.0))
            .is_some_and(|c| matches!(c.kind, ClipKind::Cut { .. }));
        while cut
            && self
                .rows
                .get(end)
                .and_then(|r| self.clips.get(r.id.0))
                .is_some_and(|c| c.kind == ClipKind::Tail)
        {
            end += 1;
        }
        index..end
    }

    /// The index of the cut row of the message the row at `index` is in,
    /// when it is in a cut message.
    pub fn cut_of(&self, index: usize) -> Option<usize> {
        let mut at = index;
        loop {
            let clip = self.clips.get(self.rows.get(at)?.id.0)?;
            match clip.kind {
                ClipKind::Cut { .. } => return Some(at),
                ClipKind::Tail => at = at.checked_sub(1)?,
            }
        }
    }

    /// The fold of the row at `index`, when it can fold.
    pub fn fold_at(&self, index: usize) -> Option<FoldAt> {
        let row = self.feed_row(index)?;
        (row.default != Fold::None).then(|| FoldAt {
            id: row.row_id(),
            key: row.fold_key(),
            default: row.default,
            open: row.open,
        })
    }
}

impl RowList for FeedList {
    type Row = FeedRow;

    const READS_ABOVE: bool = true;

    fn len(&self) -> usize {
        self.rows.len()
    }

    /// The row with the row before it as the row above: right unless a
    /// closed fold hides rows between them, which only a surface knows.
    /// The surface calls `get_at`.
    fn get(&self, index: usize) -> Option<FeedRow> {
        self.get_at(index, index.checked_sub(1))
    }

    fn get_at(&self, index: usize, above: Option<usize>) -> Option<FeedRow> {
        use ev_live::row::model::{BlockKind, Role};

        let mut row = self.with_above(self.feed_row(index)?, above);
        if let RowBody::Text(block) = row.body()
            && block.role == Role::Note
            && block.kind == BlockKind::Paragraph
            && block.spans.is_empty()
            && let Some(previous) = index.checked_sub(1).and_then(|i| self.read(i))
            && previous.depth + 1 == row.nesting()
            && let RowBody::Group(head) = &*previous.body
            && head.full_lead_intent
            && head.title() == &*block.text
        {
            row.lead = true;
        }
        Some(row)
    }
}

/// The regions of `live` as changes for `Surface::set_rows`, in `out`,
/// each widened by the row before and the row after it when those exist
/// in both lists: a row's painter reads its neighbors (see [`FeedRow`]).
/// The regions come from `SessionSnap::changes_since`: the publisher's
/// own list when the reader saw the generation before, else a diff, so
/// this thread walks no tree for what the publisher knows. A region the
/// widening makes touch the one before it is merged with it.
pub fn convert(live: &[LiveChange], (old_len, new_len): (usize, usize), out: &mut Vec<Change>) {
    out.clear();
    for c in live {
        let before = usize::from(c.old.start > 0 && c.new.start > 0);
        let after = usize::from(c.old.end < old_len && c.new.end < new_len);
        let next = Change {
            old: c.old.start - before..c.old.end + after,
            new: c.new.start - before..c.new.end + after,
        };
        match out.last_mut() {
            Some(last) if last.new.end >= next.new.start && last.old.end >= next.old.start => {
                last.old.end = next.old.end.max(last.old.end);
                last.new.end = next.new.end.max(last.new.end);
            }
            _ => out.push(next),
        }
    }
}

/// `change` from [`convert`] without the neighbors that draw as before,
/// for the surface, which ends a selection in a row that it is told
/// changed. `None` when nothing is left.
pub fn drawn(change: &Change, from: &FeedList, to: &FeedList) -> Option<Change> {
    let same = |old: usize, new: usize| {
        let look = |list: &FeedList, at| {
            let row = list.get(at)?;
            Some((row.id(), row.depth(), row.rev()))
        };
        look(from, old) == look(to, new)
    };
    let Change { mut old, mut new } = change.clone();
    if !old.is_empty() && !new.is_empty() && same(old.start, new.start) {
        old.start += 1;
        new.start += 1;
    }
    if !old.is_empty() && !new.is_empty() && same(old.end - 1, new.end - 1) {
        old.end -= 1;
        new.end -= 1;
    }
    (!old.is_empty() || !new.is_empty()).then_some(Change { old, new })
}

/// The change that says one row, at `index`, differs: a fold toggled.
pub fn one(index: usize) -> Change {
    Change {
        old: index..index + 1,
        new: index..index + 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn diff(lines: &[(DiffKind, u32, u32, &str)]) -> DiffChunk {
        let mut text = String::new();
        let lines: Vec<_> = lines
            .iter()
            .map(|&(kind, old, new, t)| {
                let start = u32::try_from(text.len()).expect("small");
                text.push_str(t);
                ev_live::row::model::DiffLine {
                    kind,
                    old,
                    new,
                    range: start..u32::try_from(text.len()).expect("small"),
                }
            })
            .collect();
        DiffChunk {
            path: "f.go".into(),
            text: text.into(),
            lines: lines.into(),
            ..DiffChunk::default()
        }
    }

    #[test]
    fn the_first_changed_line_counts_from_the_hunk_over_its_context() {
        use DiffKind::{Added, Context, Hunk, Removed};
        // a removal after two lines of context: the third line
        let d = diff(&[
            (Hunk, 0, 0, "@@ -10,4 +10,3 @@"),
            (Context, 10, 10, "a"),
            (Context, 11, 11, "b"),
            (Removed, 12, 0, "c"),
        ]);
        assert_eq!(first_changed_line(&d), Some(12));
        // a hunk that adds nothing starts one line on
        let d = diff(&[(Hunk, 0, 0, "@@ -5,2 +4,0 @@ fn f"), (Removed, 5, 0, "x")]);
        assert_eq!(first_changed_line(&d), Some(5));
        // an addition has its own number
        let d = diff(&[(Hunk, 0, 0, "@@ -1,1 +1,2 @@"), (Added, 0, 1, "x")]);
        assert_eq!(first_changed_line(&d), Some(1));
        // a header that does not read gives nothing to count from
        let d = diff(&[(Hunk, 0, 0, "@@ nonsense"), (Added, 0, 7, "x")]);
        assert_eq!(first_changed_line(&d), None);
    }

    #[test]
    fn folds_keep_only_what_differs_from_the_default() {
        let none = Folds::default();
        assert!(none.is_open(1, Fold::Open));
        assert!(!none.is_open(1, Fold::Closed));
        assert!(!none.is_open(1, Fold::None));
        let closed = none.with(1, Fold::Open, false).expect("changes");
        assert!(closed.collapsed.contains(&1) && closed.expanded.is_empty());
        assert!(!closed.is_open(1, Fold::Open));
        // back to the default: nothing is recorded
        assert_eq!(closed.with(1, Fold::Open, true), Some(Folds::default()));
        let opened = none.with(2, Fold::Closed, true).expect("changes");
        assert!(opened.expanded.contains(&2));
        assert_eq!(opened.with(2, Fold::Closed, true), None);
        // a row that cannot fold ignores the request
        assert_eq!(none.with(3, Fold::None, true), None);
    }
}
