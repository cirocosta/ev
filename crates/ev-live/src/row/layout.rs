//! What the index keeps of a turn: where each item's rows are, and the
//! groups' running totals; and the pieces every layout step uses.

#![allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
// row counts, byte offsets and line numbers of one row or one turn fit in
// 32 bits: a transcript string is far smaller than 4 GiB.

use std::sync::Arc;

use ev_protocol::{Item, Turn};

use super::groups::{Agg, Contrib, Member};
use super::items::Class;
use super::model::{Fold, Row, RowBody};
use super::{Piece, RowId};

/// No group, no call.
pub(super) const NONE: u32 = u32::MAX;

#[derive(Copy, Clone, PartialEq, Eq, Default)]
pub(super) enum EntryKind {
    #[default]
    Setup,
    Note,
    Turn,
}

impl EntryKind {
    pub(super) fn of(entry: &ev_protocol::Entry) -> Self {
        match entry {
            ev_protocol::Entry::Turn(_) => Self::Turn,
            ev_protocol::Entry::Setup(_) => Self::Setup,
            ev_protocol::Entry::Note(_) => Self::Note,
        }
    }

    /// The row kind of a setup line or a note; a turn's rows have their
    /// own kinds.
    pub(super) fn line_kind(self) -> super::Kind {
        if self == Self::Setup {
            super::Kind::Setup
        } else {
            super::Kind::Note
        }
    }
}

/// Where one item's rows are in its turn.
pub(super) struct ItemRows {
    /// The offset of its first row from the turn's head row.
    pub(super) off: u32,
    /// Its rows, with the group head in front when it has one.
    pub(super) len: u32,
    pub(super) head: bool,
    pub(super) group: u32,
    pub(super) class: Class,
    pub(super) id: RowId,
    pub(super) contrib: Contrib,
    /// A run call's hint, which its group's head repeats while it runs.
    pub(super) hint: Option<Arc<str>>,
    /// For an answer, which model call it is.
    pub(super) call: u32,
}

/// A run of calls and thoughts, which is nested under a head once it has
/// two items.
pub(super) struct Group {
    pub(super) first: u32,
    pub(super) last: u32,
    pub(super) first_call: u32,
    pub(super) last_call: u32,
    // a note can precede the work, but never keys its disclosure.
    first_work: u32,
    visible: u32,
    note: Option<(usize, u64)>,
    intent: Option<usize>,
    pub(super) agg: Agg,
    pub(super) fold: Fold,
}

impl Group {
    pub(super) fn new(first: usize) -> Self {
        Self {
            first: first as u32,
            last: first as u32,
            first_call: NONE,
            last_call: NONE,
            first_work: NONE,
            visible: 0,
            note: None,
            intent: None,
            agg: Agg::default(),
            fold: Fold::Open,
        }
    }

    pub(super) fn add(
        &mut self,
        at: usize,
        contrib: &Contrib,
        item: &Item,
        attachment: Option<u64>,
        visible: bool,
    ) {
        self.visible += u32::from(visible);
        self.agg.add(contrib);
        self.last = at as u32;
        if let Some(request) = attachment {
            self.note = Some((at, request));
            self.intent = None;
            return;
        }
        if self.first_work == NONE {
            self.first_work = at as u32;
        }
        if let Item::Tool(tool) = item
            && contrib.kind == Member::Call
        {
            let covered = self
                .note
                .filter(|&(_, request)| request == tool.message_seq)
                .map(|(note, _)| note);
            if self.first_call == NONE {
                self.first_call = at as u32;
                self.intent = covered;
            } else if covered != self.intent {
                self.intent = None;
            }
            self.last_call = at as u32;
        }
    }

    /// Whether the run shows under a head.
    pub(super) fn active(&self) -> bool {
        self.visible != 0
            && (self.agg.items() >= 2 || (self.note.is_some() && self.first_call != NONE))
    }

    /// A result can supply the group's first drawable row or remove its last.
    pub(super) fn change_visibility(&mut self, was: bool, now: bool) -> bool {
        let active = self.active();
        self.visible = self.visible - u32::from(was) + u32::from(now);
        active != self.active()
    }

    pub(super) fn id(&self, items: &[ItemRows]) -> RowId {
        RowId::of(super::Kind::Group, items[self.first_work as usize].id.0)
    }
}

/// The rows of a turn's items.
#[derive(Default)]
pub(super) struct TurnRows {
    pub(super) items: Vec<ItemRows>,
    pub(super) groups: Vec<Group>,
    /// A commentary item still waiting for the next model request.
    pub(super) pending_note: Option<usize>,
    /// The rows of the items together.
    pub(super) rows: u32,
    /// The turn's end row exists.
    pub(super) tail: u32,
    /// The next model call an answer will meet.
    pub(super) call: usize,
    /// The head row shows the turn's prompt.
    pub(super) prompted: bool,
    /// The item that shows the turn's plan.
    pub(super) plan: u32,
    /// The last item that is a user message with rows.
    pub(super) last_user: Option<u32>,
    /// The turn's first recall, whose line shows every recall's facts:
    /// kept as items are laid out, so an append never walks the turn.
    pub(super) first_recall: Option<u32>,
}

/// Where one entry's rows are.
pub(super) struct EntryRows {
    pub(super) start: usize,
    /// All its rows.
    pub(super) len: usize,
    pub(super) kind: EntryKind,
    /// What the entry's row ids mix in: the turn's id and its place.
    pub(super) key: u64,
    pub(super) turn: TurnRows,
}

pub(super) fn new_row(clock: &mut u32, id: RowId, depth: u8, fold: Fold, body: RowBody) -> Row {
    *clock = clock.wrapping_add(1);
    Row {
        id,
        rev: *clock,
        depth,
        fold,
        body: Arc::new(body),
    }
}

/// The rows of `pieces` of item `id`, `base` deep. A row that equals the
/// one of `old` with its id is that row.
pub(super) fn materialize(
    clock: &mut u32,
    id: RowId,
    base: u8,
    pieces: impl IntoIterator<Item = Piece>,
    old: &[Row],
    out: &mut Vec<Row>,
) {
    if old.is_empty() {
        // nothing to keep: every row is new.
        for piece in pieces {
            let depth = base + piece.depth;
            out.push(new_row(
                clock,
                id.part(piece.key),
                depth,
                piece.fold,
                piece.body,
            ));
        }
        return;
    }
    let first = out.len();
    for piece in pieces {
        let rid = id.part(piece.key);
        let depth = base + piece.depth;
        let hint = old.get(out.len() - first);
        let kept = hint
            .filter(|r| r.id == rid)
            .or_else(|| old.iter().find(|r| r.id == rid))
            .filter(|r| r.depth == depth && r.fold == piece.fold && *r.body == piece.body);
        match kept {
            Some(row) => out.push(row.clone()),
            None => out.push(new_row(clock, rid, depth, piece.fold, piece.body)),
        }
    }
}

/// The head of group `g`, and its fold default.
pub(super) fn head_body(turn: &Turn, st: &mut TurnRows, g: usize) -> (RowBody, Fold) {
    let group = &st.groups[g];
    let call_at = |at: u32| match turn.items.get(at as usize) {
        Some(Item::Tool(tool)) => Some(tool),
        _ => None,
    };
    let last = call_at(group.last_call);
    // while the last call has no result, the head repeats its hint.
    let preview = last
        .filter(|t| t.result.is_none())
        .and_then(|_| st.items.get(group.last_call as usize))
        .and_then(|item| item.hint.clone());
    let started = call_at(group.first_call).map(|t| {
        t.result
            .as_ref()
            .and_then(|r| r.run)
            .map_or(t.time, |run| run.start)
    });
    let elapsed = group.agg.elapsed_ms();
    let mut head = group.agg.head(preview, started, elapsed);
    if let Some(Item::Assistant { text, .. }) = group.intent.and_then(|at| turn.items.get(at)) {
        // The full note is a child row, not part of the head's layout input.
        let text = text.trim();
        let end = text
            .char_indices()
            .nth(160)
            .map_or(text.len(), |(at, _)| at);
        head.intent = Some(
            text[..end]
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                // a head paints plain text
                .replace("**", "")
                .replace('`', "")
                .into(),
        );
    }
    let body = RowBody::Group(head);
    // the row's own default is the one for Compact off; see `GroupHead`.
    (body, Fold::Open)
}
