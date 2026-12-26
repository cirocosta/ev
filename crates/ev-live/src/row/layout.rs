//! What the index keeps of a turn: where each item's rows are, and the
//! groups' running totals; and the pieces every layout step uses.

#![allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
// row counts, byte offsets and line numbers of one row or one turn fit in
// 32 bits: a transcript string is far smaller than 4 GiB.

use std::sync::Arc;

use ev_protocol::{CODEMODE_TOOL, Item, Turn};
use rustc_hash::FxHashSet;

use super::groups::{Agg, Contrib, Member};
use super::items::Class;
use super::model::{Fold, GroupHead, Row, RowBody};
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
    /// Its rows, including any group heads, in outer-to-inner order.
    pub(super) len: u32,
    pub(super) heads: u8,
    pub(super) path: GroupPath,
    pub(super) class: Class,
    pub(super) id: RowId,
    pub(super) contrib: Contrib,
    /// A run call's hint, which its group's head repeats while it runs.
    pub(super) hint: Option<Arc<str>>,
    /// For an answer, which model call it is.
    pub(super) call: u32,
}

/// The activity run and, within it, the item's commentary request.
#[derive(Clone, Copy, Default)]
pub(super) struct GroupPath {
    pub(super) outer: Option<usize>,
    pub(super) commentary: Option<usize>,
}

impl GroupPath {
    pub(super) fn iter(self) -> impl Iterator<Item = usize> {
        [self.outer, self.commentary].into_iter().flatten()
    }

    pub(super) fn without(self, other: Self) -> Self {
        Self {
            outer: self.outer.filter(|&g| other.outer != Some(g)),
            commentary: self.commentary.filter(|&g| other.commentary != Some(g)),
        }
    }
}

/// A run of calls and thoughts. A commentary heads its own request;
/// an ordinary run needs two items to get a head.
pub(super) struct Group {
    pub(super) first: u32,
    pub(super) last: u32,
    first_call: u32,
    last_call: u32,
    first_work: u32,
    visible: u32,
    visible_tools: u32,
    request: Option<u64>,
    seen_tool: bool,
    // only commentary containing a program needs this index.
    programs: Option<Box<FxHashSet<Arc<str>>>>,
    pub(super) agg: Agg,
}

impl Group {
    pub(super) fn new(first: usize, request: Option<u64>) -> Self {
        Self {
            first: first as u32,
            last: first as u32,
            first_call: NONE,
            last_call: NONE,
            first_work: NONE,
            visible: 0,
            visible_tools: 0,
            request,
            seen_tool: false,
            programs: None,
            agg: Agg::default(),
        }
    }

    /// A commentary admits leading thoughts and contiguous calls from
    /// its request, including the work of programs in that request.
    pub(super) fn admits(&mut self, item: &Item, parent: Option<&str>) -> bool {
        let Some(request) = self.request else {
            return true;
        };
        match item {
            Item::Thinking { .. } => !self.seen_tool,
            Item::Tool(tool)
                if tool.message_seq == request
                    || parent.is_some_and(|id| {
                        self.programs
                            .as_ref()
                            .is_some_and(|programs| programs.contains(id))
                    }) =>
            {
                self.seen_tool = true;
                true
            }
            _ => false,
        }
    }

    pub(super) fn add(&mut self, at: usize, contrib: &Contrib, item: &Item, visible: bool) {
        self.visible += u32::from(visible);
        self.agg.add(contrib);
        self.last = at as u32;
        if self.first_work == NONE && !matches!(item, Item::Assistant { .. }) {
            self.first_work = at as u32;
        }
        if let Item::Tool(tool) = item {
            if self.request == Some(tool.message_seq) && tool.call.name == CODEMODE_TOOL {
                self.programs
                    .get_or_insert_with(Box::default)
                    .insert(Arc::from(tool.call.id.as_str()));
            }
            self.visible_tools += u32::from(visible);
            if contrib.kind == Member::Call {
                if self.first_call == NONE {
                    self.first_call = at as u32;
                }
                self.last_call = at as u32;
            }
        }
    }

    /// Whether the run shows under a head.
    pub(super) fn active(&self) -> bool {
        if self.request.is_some() {
            self.visible_tools != 0
        } else {
            self.visible != 0 && self.agg.items() >= 2
        }
    }

    /// A result can supply the group's first drawable row or remove its last.
    pub(super) fn change_visibility(&mut self, tool: bool, was: bool, now: bool) -> bool {
        let active = self.active();
        self.visible = self.visible - u32::from(was) + u32::from(now);
        if tool {
            self.visible_tools = self.visible_tools - u32::from(was) + u32::from(now);
        }
        active != self.active()
    }

    pub(super) fn id(&self, items: &[ItemRows]) -> RowId {
        // the outer head keeps the legacy work-based ID even when it sits
        // before a commentary. the inner head follows the note itself.
        let at = if self.request.is_some() {
            self.first
        } else {
            self.first_work
        };
        RowId::of(super::Kind::Group, items[at as usize].id.0)
    }
}

/// The rows of a turn's items.
#[derive(Default)]
pub(super) struct TurnRows {
    pub(super) items: Vec<ItemRows>,
    pub(super) groups: Vec<Group>,
    /// The groups still accepting adjacent items, including across appends.
    pub(super) open: GroupPath,
    /// The pending note and the outer run it would continue if attached.
    pub(super) pending_note: Option<(usize, Option<usize>)>,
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
}

impl TurnRows {
    pub(super) fn active_groups(&self, path: GroupPath) -> impl Iterator<Item = usize> + '_ {
        path.iter().filter(|&g| self.groups[g].active())
    }

    pub(super) fn item_depth(&self, path: GroupPath) -> u8 {
        1 + self.active_groups(path).count() as u8
    }

    /// The offset within the first item and the depth of a group's head.
    pub(super) fn head_slot(&self, g: usize) -> (usize, u8) {
        let first = self.groups[g].first;
        let item = &self.items[first as usize];
        let outer = item
            .path
            .outer
            .filter(|&outer| outer != g && self.groups[outer].active());
        let offset = usize::from(outer.is_some_and(|outer| self.groups[outer].first == first));
        (offset, 1 + u8::from(outer.is_some()))
    }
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
pub(super) fn head_body(
    turn: &Turn,
    st: &TurnRows,
    g: usize,
    previous: Option<&GroupHead>,
) -> (RowBody, Fold) {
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
    if group.request.is_some()
        && let Item::Assistant { text, .. } = &turn.items[group.first as usize]
    {
        // once its parent is open, a commentary shows its calls in either mode.
        head.compact_on = Fold::Open;
        head.compact_off = Fold::Open;
        // A persisted commentary item is immutable. Refreshing the same
        // group's header only changes its activity totals, not its intent.
        if let Some(previous) = previous {
            head.intent.clone_from(&previous.intent);
            head.full_lead_intent = previous.full_lead_intent;
            return (RowBody::Group(head), Fold::Open);
        }
        // The full note is a child row, not part of the head's layout input.
        let text = text.trim();
        let end = text
            .char_indices()
            .nth(160)
            .map_or(text.len(), |(at, _)| at);
        let intent = intent_text(&text[..end]);
        if !intent.trim().is_empty() {
            head.full_lead_intent = intent == text;
            head.intent = Some(intent.into());
        }
    }
    let fold = head.compact_off;
    (RowBody::Group(head), fold)
}

fn intent_text(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = String::with_capacity(flat.len());
    let mut rest = flat.as_str();
    let mut code = 0;
    loop {
        let (part, ticks) = rest.find('`').map_or((rest, ""), |at| rest.split_at(at));
        if code == 0 {
            out.extend(part.split("**"));
        } else {
            out.push_str(part);
        }
        if ticks.is_empty() {
            return out;
        }
        let n = ticks.bytes().take_while(|&b| b == b'`').count();
        // a different run length is literal inside code. the heading can
        // end in code when its source was cut to the character limit.
        if code == 0 {
            code = n;
        } else if code == n {
            code = 0;
        } else {
            out.push_str(&ticks[..n]);
        }
        rest = &ticks[n..];
    }
}
