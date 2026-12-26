//! The turn side of the derive step: laying out a whole turn, appending
//! items to it (forming and growing groups), rebuilding one item in
//! place, and keeping group heads and the turn's head and plan in step.

#![allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
// row counts, byte offsets and line numbers of one row or one turn fit in
// 32 bits: a transcript string is far smaller than 4 GiB.

use std::ops::Range;
use std::sync::Arc;

use ev_protocol::{Entry, Item, Turn};

use super::derive::Deriver;
use super::entries;
use super::items::{self, Built, Class, Cx, Preamble};
use super::layout::{
    EntryKind, Group, GroupPath, ItemRows, NONE, TurnRows, head_body, materialize, new_row,
};
use super::model::{Fold, Row};
use super::{Kind, Piece, RowId};

impl Deriver<'_> {
    /// The rows of a whole turn and where they are. `old` holds the rows
    /// and layout the turn had, whose equal rows are kept.
    #[allow(clippy::too_many_lines)] // one pass that lays out the whole turn
    pub(super) fn layout_turn(
        &mut self,
        at: usize,
        key: u64,
        turn: &Turn,
        old: Option<(&[Row], &TurnRows)>,
    ) -> (Vec<Row>, TurnRows) {
        let transcript = self.transcript;
        self.index.waits.clear_entry(at);
        let cx = Cx {
            transcript,
            entry: at,
            turn,
            key,
            cwd: &transcript.state.session.cwd,
            machine: self.machine,
        };
        let mut st = TurnRows {
            items: Vec::with_capacity(turn.items.len()),
            ..TurnRows::default()
        };
        let mut builts: Vec<Built> = Vec::with_capacity(turn.items.len());
        // the pieces of every item, one after the other.
        let mut all: Vec<Piece> = Vec::with_capacity(2 * turn.items.len() + 2);
        for (i, item) in turn.items.iter().enumerate() {
            // a call keeps its line's words, which can cost a parse
            let prev = old.and_then(|(rows, st)| {
                let Item::Tool(tool) = item else { return None };
                let at = st.items.get(i)?;
                let row = rows.get(at.off as usize + usize::from(at.heads))?;
                (row.id == items::tool_id(key, &tool.call.id)).then_some(&*row.body)
            });
            let built = items::build(
                &cx,
                &mut self.index.process_previews,
                i,
                Some(&mut st.call),
                None,
                prev,
                &mut all,
            );
            self.index
                .waits
                .record(&transcript.state, &turn.items[i], (at, i), built.id);
            builts.push(built);
        }
        for i in 0..turn.items.len() {
            self.note_report(at, i);
        }
        for (i, built) in builts.iter().enumerate() {
            note_item(&mut st, i, built.user, &turn.items[i], built.preamble);
            let (path, _) = Self::join_groups(&mut st, &cx, i, built);
            st.items.push(ItemRows {
                off: 0,
                len: 0,
                heads: 0,
                path,
                class: built.class,
                id: built.id,
                contrib: built.contrib,
                hint: built.hint.clone(),
                call: built.call as u32,
            });
        }
        let mut rows = Vec::with_capacity(all.len() + st.groups.len() + 2);
        let mut pieces = all.into_iter();
        let head = entries::turn_head(transcript, at, turn);
        let head_id = RowId::of(Kind::TurnStart, key);
        let old_head = old
            .and_then(|(rows, _)| rows.first())
            .filter(|r| r.id == head_id);
        rows.push(match old_head {
            Some(row) if *row.body == head && row.depth == 0 && row.fold == Fold::Open => {
                row.clone()
            }
            _ => new_row(&mut self.index.clock, head_id, 0, Fold::Open, head),
        });
        st.prompted = turn.prompt().is_some();
        for (i, built) in builts.into_iter().enumerate() {
            let off = rows.len();
            let path = st.items[i].path;
            // the item's old rows, without group heads.
            let old_item: &[Row] = match old {
                Some((old_rows, old_st)) => old_st
                    .items
                    .get(i)
                    .filter(|o| o.id == built.id)
                    .and_then(|o| {
                        let from = o.off as usize + usize::from(o.heads);
                        old_rows.get(from..(o.off + o.len) as usize)
                    })
                    .unwrap_or_default(),
                None => &[],
            };
            for g in st
                .active_groups(path)
                .filter(|&g| st.groups[g].first as usize == i)
            {
                let (body, fold) = head_body(turn, &st, g, None);
                let (slot, depth) = st.head_slot(g);
                debug_assert_eq!(off + slot, rows.len());
                let hid = st.groups[g].id(&st.items);
                let old_head = old.and_then(|(old_rows, old_st)| {
                    let o = old_st.items.get(i)?;
                    let from = o.off as usize;
                    old_rows
                        .get(from..from + usize::from(o.heads))?
                        .iter()
                        .find(|r| r.id == hid)
                });
                rows.push(match old_head {
                    Some(r) if *r.body == body && r.fold == fold && r.depth == depth => r.clone(),
                    _ => new_row(&mut self.index.clock, hid, depth, fold, body),
                });
            }
            let heads = (rows.len() - off) as u8;
            if built.plan {
                st.plan = i as u32;
            }
            let base = st.item_depth(path);
            materialize(
                &mut self.index.clock,
                built.id,
                base,
                pieces.by_ref().take(built.pieces.len()),
                old_item,
                &mut rows,
            );
            let item = &mut st.items[i];
            item.off = off as u32;
            item.len = (rows.len() - off) as u32;
            item.heads = heads;
        }
        st.rows = (rows.len() - 1) as u32;
        let cwd = &self.transcript.state.session.cwd;
        if let Some(body) = entries::turn_end(turn, key, self.machine, cwd, st.last_user.is_some())
        {
            let id = RowId::of(Kind::TurnEnd, key);
            let old_end = old
                .and_then(|(old_rows, _)| old_rows.last())
                .filter(|r| r.id == id);
            rows.push(match old_end {
                Some(r) if *r.body == body && r.depth == 1 => r.clone(),
                _ => new_row(&mut self.index.clock, id, 1, Fold::None, body),
            });
            st.tail = 1;
        }
        (rows, st)
    }

    /// Derives turn `entry` again and puts its rows where the old ones
    /// were.
    pub(super) fn rebuild_turn(&mut self, entry: usize) {
        let transcript = self.transcript;
        let Some(Entry::Turn(turn)) = transcript.entries.get(entry) else {
            return;
        };
        let rows = &mut self.index.entries[entry];
        let (start, len, key) = (rows.start, rows.len, rows.key);
        let old_st = std::mem::take(&mut rows.turn);
        let old_rows = self.rows_of(start..start + len);
        let (new, st) = self.layout_turn(entry, key, turn, Some((&old_rows, &old_st)));
        self.index.entries[entry].turn = st;
        self.replace(entry, start..start + len, new);
    }

    /// Moves the offsets of the items after `item`, and the turn's row
    /// count, by `delta` rows.
    fn shift(st: &mut TurnRows, item: usize, delta: isize) {
        for later in &mut st.items[item + 1..] {
            later.off = later.off.saturating_add_signed(delta as i32);
        }
        st.rows = st.rows.saturating_add_signed(delta as i32);
    }

    /// Brings the rows of turn `entry`'s items to the transcript's count:
    /// derives the new ones, or derives the turn again when items went.
    pub(super) fn sync_items(&mut self, entry: usize) {
        let transcript = self.transcript;
        let Some(Entry::Turn(turn)) = transcript.entries.get(entry) else {
            return;
        };
        let rows = &self.index.entries[entry];
        if rows.kind != EntryKind::Turn || rows.turn.items.len() == turn.items.len() {
            return;
        }
        if rows.turn.items.len() > turn.items.len() {
            self.rebuild_turn(entry);
            return;
        }
        let mut st = std::mem::take(&mut self.index.entries[entry].turn);
        let from = st.items.len();
        if self.append_items(entry, &mut st, turn, from..turn.items.len()) {
            self.index.entries[entry].turn = st;
            self.rebuild_turn(entry);
        } else {
            self.index.entries[entry].turn = st;
            for item in from..turn.items.len() {
                self.rebuild_approved_call(entry, item);
            }
        }
    }

    /// Derives the call that the approval at `item` names, when it is one:
    /// a call that waits for approval says so, and says so no more once
    /// it is decided.
    pub(super) fn rebuild_approved_call(&mut self, entry: usize, item: usize) {
        let Some(Entry::Turn(turn)) = self.transcript.entries.get(entry) else {
            return;
        };
        let Some(Item::Approval { approval, .. }) = turn.items.get(item) else {
            return;
        };
        if let Some(call) = turn.items[..item]
            .iter()
            .rposition(|i| matches!(i, Item::Tool(t) if t.call.id == approval.call_id))
        {
            self.rebuild_item(entry, call);
        }
    }

    /// A later `plan` call can already have a result when the call and
    /// result arrive together. Only a result can change the first plan row.
    fn plan_changes(turn: &Turn, at: usize) -> bool {
        matches!(&turn.items[at], Item::Tool(t) if t.is_plan() && t.result.is_some())
            && items::first_plan(turn).is_some_and(|first| first < at)
    }

    /// Derives the new items `range` of a turn after its last item.
    /// Returns whether the turn must be derived again instead.
    fn append_items(
        &mut self,
        entry: usize,
        st: &mut TurnRows,
        turn: &Turn,
        mut range: Range<usize>,
    ) -> bool {
        let transcript = self.transcript;
        let key = self.index.entries[entry].key;
        let cx = Cx {
            transcript,
            entry,
            turn,
            key,
            cwd: &transcript.state.session.cwd,
            machine: self.machine,
        };
        self.replay_pending_note(st, &mut range, &cx);
        let mut pending = GroupPath::default();
        for i in range {
            if Self::plan_changes(turn, i) {
                return true;
            }
            self.note_report(entry, i);
            let mut cursor = st.call;
            let mut scratch = std::mem::take(&mut self.index.pieces);
            scratch.clear();
            let built = items::build(
                &cx,
                &mut self.index.process_previews,
                i,
                Some(&mut cursor),
                None,
                None,
                &mut scratch,
            );
            self.index
                .waits
                .record(&transcript.state, &turn.items[i], (entry, i), built.id);
            st.call = cursor;
            let (id, class, contrib) = (built.id, built.class, built.contrib);
            let hint = built.hint.clone();
            let call = built.call as u32;
            if built.plan {
                st.plan = i as u32;
            }
            note_item(st, i, built.user, &turn.items[i], built.preamble);
            let (path, formed) = Self::join_groups(st, &cx, i, &built);
            // the item is listed before its group's head is built, so
            // that the head can read its hint.
            st.items.push(ItemRows {
                off: 1 + st.rows,
                len: 0,
                heads: 0,
                path,
                class,
                id,
                contrib,
                hint,
                call,
            });
            for g in formed.iter() {
                self.form_group(entry, st, turn, g);
            }
            // a stream's rows become the message's: equal ones are kept.
            let streamed = if self.index.stream.id() == Some(id) {
                self.index.stream.rows()
            } else {
                &[]
            };
            let mut rows = Vec::with_capacity(built.pieces.len());
            materialize(
                &mut self.index.clock,
                id,
                st.item_depth(path),
                scratch.drain(..),
                streamed,
                &mut rows,
            );
            self.index.pieces = scratch;
            let off = st.items[i].off;
            let at = self.index.entries[entry].start + off as usize;
            let len = rows.len() as u32;
            self.replace(entry, at..at, rows);
            st.rows += len;
            st.items[i].len = len;
            // Forming a group moves rows immediately. Its totals only need
            // refreshing when we leave it or publish the batch. Hidden
            // items contribute nothing and can sit inside a run.
            if class != Class::Hidden {
                for g in pending.without(path).iter() {
                    self.refresh_head(entry, st, turn, g);
                }
                pending = path.without(formed);
            }
        }
        for g in pending.iter() {
            self.refresh_head(entry, st, turn, g);
        }
        if !st.prompted && turn.prompt().is_some() {
            st.prompted = true;
            self.refresh_turn_head(entry, turn);
        }
        false
    }

    /// Adds an item to its outer run and, if covered, a commentary request.
    /// The second path lists the groups that just acquired a header.
    fn join_groups(
        st: &mut TurnRows,
        cx: &Cx<'_>,
        i: usize,
        built: &Built,
    ) -> (GroupPath, GroupPath) {
        let turn = cx.turn;
        let item = &turn.items[i];
        if built.class == Class::Barrier {
            st.open = GroupPath::default();
        }
        if st.open.commentary.is_some_and(|g| {
            let parent = match item {
                Item::Tool(tool) if tool.message_seq == 0 && !tool.human_shell => {
                    cx.transcript.parent(cx.entry, i)
                }
                _ => None,
            };
            !st.groups[g].admits(item, parent)
        }) {
            st.open.commentary = None;
        }
        if !matches!(built.class, Class::Run | Class::Mail) {
            return (GroupPath::default(), GroupPath::default());
        }
        if st.open.outer.is_none() && built.class == Class::Run {
            st.open.outer = Some(st.groups.len());
            st.groups.push(Group::new(i, None));
        }
        if let Preamble::Attached(request) = built.preamble {
            st.open.commentary = Some(st.groups.len());
            st.groups.push(Group::new(i, Some(request)));
        }
        let path = st.open;
        let mut forms = |group: Option<usize>| {
            group.filter(|&g| {
                let run = &mut st.groups[g];
                let was_active = run.active();
                run.add(i, &built.contrib, item, !built.pieces.is_empty());
                !was_active && run.active()
            })
        };
        let formed = GroupPath {
            outer: forms(path.outer),
            commentary: forms(path.commentary),
        };
        (path, formed)
    }

    fn replay_pending_note(&mut self, st: &mut TurnRows, range: &mut Range<usize>, cx: &Cx<'_>) {
        let entry = cx.entry;
        let turn = cx.turn;
        // Only the standalone note and the thoughts after it need replay.
        // A pending note temporarily closes the previous activity run.
        // Nothing in the suffix has affected its totals, so restore it.
        if let Some((note, outer)) = st.pending_note
            && range
                .clone()
                .any(|i| matches!(&turn.items[i], Item::Tool(_)))
            && matches!(items::preamble(cx, note), Preamble::Attached(_))
        {
            let start = self.index.entries[entry].start;
            let off = st.items[note].off;
            self.replace(
                entry,
                start + off as usize..start + 1 + st.rows as usize,
                Vec::new(),
            );
            st.rows = off - 1;
            st.call = st.items[note].call as usize;
            st.items.truncate(note);
            let groups = st
                .groups
                .partition_point(|group| (group.first as usize) < note);
            st.groups.truncate(groups);
            st.open = GroupPath {
                outer,
                commentary: None,
            };
            range.start = note;
        }
    }

    /// Wraps the group's existing rows, including any already formed inner head.
    fn form_group(&mut self, entry: usize, st: &mut TurnRows, turn: &Turn, g: usize) {
        let first = st.groups[g].first as usize;
        let start = self.index.entries[entry].start;
        let (slot, depth) = st.head_slot(g);
        let off = st.items[first].off as usize + slot;
        // the current item's rows have not been inserted yet.
        let end = st.items[st.groups[g].last as usize].off as usize;
        let old = self.rows_of(start + off..start + end);
        let (body, fold) = head_body(turn, st, g, None);
        let hid = st.groups[g].id(&st.items);
        let clock = &mut self.index.clock;
        let mut new = Vec::with_capacity(old.len() + 1);
        new.push(new_row(clock, hid, depth, fold, body));
        for row in old {
            *clock = clock.wrapping_add(1);
            new.push(Row {
                depth: row.depth + 1,
                rev: *clock,
                ..row
            });
        }
        self.replace(entry, start + off..start + end, new);
        st.items[first].len += 1;
        st.items[first].heads += 1;
        Self::shift(st, first, 1);
        // every row already in the group moved one slot right.
    }

    /// Builds the head of group `g` again from its totals.
    fn refresh_head(&mut self, entry: usize, st: &TurnRows, turn: &Turn, g: usize) {
        if !st.groups[g].active() {
            return;
        }
        let first = st.groups[g].first as usize;
        let (slot, depth) = st.head_slot(g);
        let at = self.index.entries[entry].start + st.items[first].off as usize + slot;
        let hid = st.groups[g].id(&st.items);
        let previous = self.rows.get(at).filter(|row| row.id == hid);
        let previous_head = previous.and_then(|row| match &*row.body {
            super::model::RowBody::Group(head) => Some(head),
            _ => None,
        });
        let (body, fold) = head_body(turn, st, g, previous_head);
        if let Some(old) = previous
            && old.depth == depth
            && old.fold == fold
            && *old.body == body
        {
            return;
        }
        let row = new_row(&mut self.index.clock, hid, depth, fold, body);
        self.detach();
        self.rows.set(at, row);
    }

    /// Builds the head row of turn `entry` again.
    pub(super) fn refresh_turn_head(&mut self, entry: usize, turn: &Turn) {
        let rows = &self.index.entries[entry];
        let (at, key) = (rows.start, rows.key);
        let body = entries::turn_head(self.transcript, entry, turn);
        if self.rows.get(at).is_some_and(|old| *old.body == body) {
            return;
        }
        let row = new_row(
            &mut self.index.clock,
            RowId::of(Kind::TurnStart, key),
            0,
            Fold::Open,
            body,
        );
        self.detach();
        self.rows.set(at, row);
    }

    /// Rebuilds item `item` of turn `entry` in place.
    pub(super) fn rebuild_item(&mut self, entry: usize, item: usize) {
        let transcript = self.transcript;
        let Some(Entry::Turn(turn)) = transcript.entries.get(entry) else {
            return;
        };
        let rows = &self.index.entries[entry];
        if rows.kind != EntryKind::Turn || item >= rows.turn.items.len().min(turn.items.len()) {
            return;
        }
        let mut st = std::mem::take(&mut self.index.entries[entry].turn);
        let derive_again = self.rebuild_item_in(entry, &mut st, turn, item);
        self.index.entries[entry].turn = st;
        if derive_again {
            self.rebuild_turn(entry);
        }
    }

    fn rebuild_item_in(
        &mut self,
        entry: usize,
        st: &mut TurnRows,
        turn: &Turn,
        item: usize,
    ) -> bool {
        let transcript = self.transcript;
        let key = self.index.entries[entry].key;
        let cx = Cx {
            transcript,
            entry,
            turn,
            key,
            cwd: &transcript.state.session.cwd,
            machine: self.machine,
        };
        let start = self.index.entries[entry].start;
        let (off, len, head) = {
            let it = &st.items[item];
            (it.off as usize, it.len as usize, usize::from(it.heads))
        };
        let old = self.rows_of(start + off + head..start + off + len);
        let prev = old.first().map(|r| Arc::clone(&r.body));
        let mut scratch = std::mem::take(&mut self.index.pieces);
        scratch.clear();
        let built = items::build(
            &cx,
            &mut self.index.process_previews,
            item,
            None,
            Some(st.items[item].call as usize),
            prev.as_deref(),
            &mut scratch,
        );
        if built.class != st.items[item].class || built.id != st.items[item].id {
            self.index.pieces = scratch;
            return true;
        }
        self.index.waits.record(
            &transcript.state,
            &turn.items[item],
            (entry, item),
            built.id,
        );
        let path = st.items[item].path;
        let tool = matches!(&turn.items[item], Item::Tool(_));
        for group in path.iter() {
            let g = &mut st.groups[group];
            if g.change_visibility(tool, !old.is_empty(), !built.pieces.is_empty()) {
                self.index.pieces = scratch;
                return true;
            }
            g.agg.replace(&st.items[item].contrib, &built.contrib);
        }
        st.items[item].contrib = built.contrib;
        st.items[item].hint.clone_from(&built.hint);
        if built.plan {
            st.plan = item as u32;
        }
        if built.user {
            st.last_user = st.last_user.max(Some(item as u32));
        }
        let mut rows = Vec::with_capacity(old.len() + 1);
        materialize(
            &mut self.index.clock,
            built.id,
            st.item_depth(path),
            scratch.drain(..),
            &old,
            &mut rows,
        );
        self.index.pieces = scratch;
        let delta = rows.len() as isize - old.len() as isize;
        self.replace(entry, start + off + head..start + off + len, rows);
        if delta != 0 {
            st.items[item].len = st.items[item].len.saturating_add_signed(delta as i32);
            Self::shift(st, item, delta);
        }
        for g in path.iter() {
            self.refresh_head(entry, st, turn, g);
        }
        false
    }

    /// The turn just ended: its plan folds. A group's fold does not
    /// depend on the turn.
    pub(super) fn turn_ended(&mut self, entry: usize, turn: &Turn) {
        let mut st = std::mem::take(&mut self.index.entries[entry].turn);
        let plan = st.plan;
        if plan != NONE && (plan as usize) < st.items.len() {
            self.rebuild_item_in(entry, &mut st, turn, plan as usize);
        }
        self.index.entries[entry].turn = st;
    }
}

/// Notes what item `i` tells the turn's rows about the turn: whether it
/// is the latest user message with rows.
fn note_item(st: &mut TurnRows, i: usize, user: bool, item: &Item, preamble: Preamble) {
    if preamble == Preamble::Pending {
        st.pending_note = Some((i, st.open.outer));
    } else if !matches!(item, Item::Thinking { .. }) {
        st.pending_note = None;
    }
    if user {
        st.last_user = Some(i as u32);
    }
}
