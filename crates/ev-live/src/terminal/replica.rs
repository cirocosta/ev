//! The viewer's replica of the server's screen.
//!
//! The server keeps the screen and sends states: a baseline (`base` 0)
//! or a delta against the revision the viewer took. A state names the
//! rows of the screen (`live`), the rows that scrolled into the history
//! (`history_add`), how many old history rows were dropped, and carries
//! only the rows whose content changed. A row that moved from the screen
//! into the history carries nothing: the replica keeps the `Arc<Line>` it
//! built for it, so an unchanged line is never built again.
//!
//! A state that does not fit the replica (a base it does not hold, a row
//! it cannot place) is refused whole, before anything changes, and the
//! caller asks for a resync.

use std::collections::VecDeque;
use std::sync::Arc;

use ev_protocol::terminal as wire;
use rustc_hash::FxHashMap;

use super::snap::{
    BLOCK, Colors, Cursor, CursorShape, Glyph, History, Line, Run, Size, TerminalSnap,
};

type Block = Vec<Arc<Line>>;

pub(crate) struct Replica {
    epoch: u64,
    revision: u64,
    blocks: VecDeque<Arc<Block>>,
    /// Lines dropped from the front of the first block.
    head: usize,
    len: usize,
    /// How many history lines were dropped since the baseline: the
    /// absolute number of the oldest line.
    start: u64,
    /// Changes on every full state, including a resync in the same epoch.
    history_generation: u64,
    /// History line id to absolute number.
    index: FxHashMap<u64, u64>,
    live: Vec<Arc<Line>>,
    live_by_id: FxHashMap<u64, usize>,
    next_revision: u64,
    limit: usize,
    size: Size,
    cursor: Option<Cursor>,
    colors: Option<Arc<Colors>>,
    reverse: bool,
    style_revision: u64,
    /// Lines built since the replica was made, for tests and counters.
    pub(crate) built: u64,
}

impl Replica {
    pub(crate) fn new(size: Size, limit: usize) -> Self {
        Self {
            epoch: 0,
            revision: 0,
            blocks: VecDeque::new(),
            head: 0,
            len: 0,
            start: 0,
            history_generation: 0,
            index: FxHashMap::default(),
            live: Vec::new(),
            live_by_id: FxHashMap::default(),
            next_revision: 1,
            limit: limit.max(1),
            size,
            cursor: None,
            colors: None,
            reverse: false,
            style_revision: 0,
            built: 0,
        }
    }

    /// Takes in `state`. False means it did not fit and nothing changed.
    #[allow(clippy::too_many_lines)] // check, then change: one pass each
    pub(crate) fn apply(&mut self, mut state: wire::State) -> bool {
        let reset = state.base == 0;
        if (!reset && (self.revision != state.base || self.epoch != state.epoch))
            || (reset && state.colors.is_empty())
            || state.live.len() != usize::from(state.size.rows)
        {
            return false;
        }
        let drop = if reset {
            self.len
        } else {
            state.history_drop as usize
        };
        if drop > self.len || self.len - drop + state.history_add.len() > self.limit {
            return false;
        }
        // Index the decoded rows in place. Only their runs need to move,
        // and only after the whole state has passed validation.
        let mut changed =
            FxHashMap::with_capacity_and_hasher(state.rows.len(), rustc_hash::FxBuildHasher);
        for row in &mut state.rows {
            if row.id == 0 || changed.insert(row.id, row).is_some() {
                return false;
            }
        }
        // the first absolute number that survives the drop
        let kept_from = if reset {
            u64::MAX
        } else {
            self.start + drop as u64
        };
        let kept = |id: u64, index: &FxHashMap<u64, u64>| {
            !reset && index.get(&id).is_some_and(|n| *n >= kept_from)
        };
        // a candidate is checked whole before the replica changes
        let known_live = |id: u64| !reset && self.live_by_id.contains_key(&id);
        for id in &state.history_add {
            if !(changed.contains_key(id) || known_live(*id)) || kept(*id, &self.index) {
                return false;
            }
        }
        for id in &state.live {
            if !(changed.contains_key(id) || known_live(*id) || kept(*id, &self.index)) {
                return false;
            }
        }

        if reset {
            self.blocks.clear();
            self.head = 0;
            self.len = 0;
            self.start = 0;
            self.history_generation += 1;
            self.index.clear();
            self.live.clear();
            self.live_by_id.clear();
        }
        if !reset {
            self.drop_front(drop);
        }
        let old_live = std::mem::take(&mut self.live);
        let old_by_id = std::mem::take(&mut self.live_by_id);

        for id in state.history_add {
            let line = match changed.remove(&id) {
                Some(row) => self.build(row),
                None => Arc::clone(&old_live[old_by_id[&id]]),
            };
            self.push_history(line);
        }
        let mut screen = Vec::with_capacity(state.live.len());
        let mut by_id =
            FxHashMap::with_capacity_and_hasher(state.live.len(), rustc_hash::FxBuildHasher);
        for (at, id) in state.live.iter().enumerate() {
            let line = if let Some(row) = changed.remove(id) {
                self.build(row)
            } else if let Some(&was) = old_by_id.get(id) {
                Arc::clone(&old_live[was])
            } else {
                // kept history row shown on the screen: share it
                match self.history_line(*id) {
                    Some(line) => line,
                    None => return self.fail_after_change(),
                }
            };
            screen.push(line);
            by_id.insert(*id, at);
        }
        self.live = screen;
        self.live_by_id = by_id;
        // what is left of `changed` rewrites history rows in place
        for (id, row) in changed {
            if let Some(&number) = self.index.get(&id) {
                let line = self.build(row);
                self.replace_history(number, line);
            }
        }
        self.epoch = state.epoch;
        self.revision = state.revision;
        self.size = Size::from_wire(state.size);
        self.cursor = match state.cursor.shape {
            0 => None,
            shape => Some(Cursor {
                row: state.cursor.row,
                col: state.cursor.col,
                shape: match shape {
                    2 => CursorShape::Underline,
                    3 => CursorShape::Beam,
                    _ => CursorShape::Block,
                },
            }),
        };
        if state.reverse != self.reverse {
            self.reverse = state.reverse;
            self.style_revision += 1;
        }
        if let Some(colors) = Colors::from_wire(&state.colors)
            && self.colors.as_deref() != Some(&colors)
        {
            self.colors = Some(Arc::new(colors));
            self.style_revision += 1;
        }
        true
    }

    /// A state passed the checks and still could not be placed: the
    /// replica is no longer one the next delta fits, so it forgets its
    /// base and the caller asks for a baseline.
    fn fail_after_change(&mut self) -> bool {
        self.revision = 0;
        self.epoch = u64::MAX;
        false
    }

    fn build(&mut self, row: &mut wire::Row) -> Arc<Line> {
        self.built += 1;
        let revision = self.next_revision;
        self.next_revision += 1;
        let decoded = std::mem::take(&mut row.runs);
        let count = decoded.len();
        let mut text = if count == 1 {
            String::new()
        } else {
            String::with_capacity(decoded.iter().map(|r| r.text.len()).sum())
        };
        // Collecting can reuse the decoded buffer. Cap the extra space
        // retained in scrollback at one spare run per line.
        let slots = decoded.capacity() * size_of::<wire::Run>() / size_of::<Run>();
        let styles = decoded.into_iter().map(|run| {
            let len = u32::try_from(run.text.len()).unwrap_or(u32::MAX);
            if count == 1 {
                text = run.text;
            } else {
                text.push_str(&run.text);
            }
            Run {
                col: run.x,
                cells: run.width,
                len,
                fg: run.fg,
                bg: run.bg,
                flags: run.flags,
                glyphs: run
                    .glyphs
                    .into_iter()
                    .map(|g| Glyph {
                        end: g.end,
                        width: g.width,
                    })
                    .collect(),
            }
        });
        let runs = if slots <= count + 1 {
            styles.collect()
        } else {
            let mut exact = Vec::with_capacity(count);
            exact.extend(styles);
            exact
        };
        Arc::new(Line {
            id: row.id,
            revision,
            width: row.width,
            copy_width: row.copy_width,
            continues: row.continues,
            spacer: row.spacer,
            text,
            runs,
        })
    }

    fn history_at(&self, i: usize) -> &Arc<Line> {
        let at = self.head + i;
        &self.blocks[at / BLOCK][at % BLOCK]
    }

    fn history_line(&self, id: u64) -> Option<Arc<Line>> {
        let number = *self.index.get(&id)?;
        let i = usize::try_from(number.checked_sub(self.start)?).ok()?;
        (i < self.len).then(|| Arc::clone(self.history_at(i)))
    }

    fn push_history(&mut self, line: Arc<Line>) {
        if self.blocks.back().is_none_or(|b| b.len() >= BLOCK) {
            self.blocks.push_back(Arc::new(Vec::with_capacity(BLOCK)));
        }
        self.index.insert(line.id, self.start + self.len as u64);
        if let Some(last) = self.blocks.back_mut() {
            Arc::make_mut(last).push(line);
        }
        self.len += 1;
    }

    fn replace_history(&mut self, number: u64, line: Arc<Line>) {
        let Some(i) = number
            .checked_sub(self.start)
            .and_then(|i| usize::try_from(i).ok())
            .filter(|i| *i < self.len)
        else {
            return;
        };
        let at = self.head + i;
        if let Some(block) = self.blocks.get_mut(at / BLOCK) {
            Arc::make_mut(block)[at % BLOCK] = line;
        }
    }

    fn drop_front(&mut self, n: usize) {
        for _ in 0..n {
            let id = self.history_at(0).id;
            self.index.remove(&id);
            self.head += 1;
            self.len -= 1;
            self.start += 1;
            if self.head == BLOCK {
                self.blocks.pop_front();
                self.head = 0;
            }
        }
        if self.len == 0 {
            self.blocks.clear();
            self.head = 0;
        }
    }

    /// Writes what the snapshot shows of the screen into `snap`. Lines
    /// are shared, not copied; the scrollback costs one pointer per
    /// block.
    pub(crate) fn fill(&self, snap: &mut TerminalSnap) {
        snap.history = History {
            blocks: self.blocks.iter().cloned().collect(),
            head: self.head,
            len: self.len,
            start: self.start,
            generation: self.history_generation,
        };
        snap.live = self.live.iter().cloned().collect();
        snap.cursor = self.cursor;
        snap.colors.clone_from(&self.colors);
        snap.style_revision = self.style_revision;
        snap.reverse = self.reverse;
        snap.epoch = self.epoch;
        if self.revision != 0 {
            snap.size = self.size;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_single_run_keeps_its_text_and_styled_runs_join_in_order() {
        let mut replica = Replica::new(Size::new(80, 24), 100);
        let wide = wire::Run {
            width: 2,
            text: "文".into(),
            glyphs: vec![wire::Glyph { end: 3, width: 2 }],
            ..Default::default()
        };
        let row = |runs| wire::Row {
            id: 1,
            width: 80,
            runs,
            ..Default::default()
        };
        let single = wide.clone();
        let ptr = single.text.as_ptr();
        let line = replica.build(&mut row(vec![single]));
        assert_eq!(line.text.as_ptr(), ptr);
        assert_eq!(line.text, "文");
        assert_eq!(line.runs[0].len, 3);
        assert_eq!(line.runs[0].glyphs, [Glyph { end: 3, width: 2 }]);

        let suffix = wire::Run {
            x: 2,
            width: 1,
            text: "!".into(),
            flags: wire::BOLD,
            ..Default::default()
        };
        let line = replica.build(&mut row(vec![wide, suffix]));
        assert_eq!(line.text, "文!");
        assert_eq!((line.runs[0].len, line.runs[1].len), (3, 1));
        assert_eq!(line.runs[1].flags, wire::BOLD);
    }

    #[test]
    fn scrollback_keeps_at_most_one_spare_run_per_line() {
        let mut replica = Replica::new(Size::new(80, 24), 100);
        for (count, capacity) in [(0, 0), (3, 3), (5, 5), (6, 6), (16, 16), (3, 80)] {
            let mut runs = Vec::with_capacity(capacity);
            runs.resize(count, wire::Run::default());
            let line = replica.build(&mut wire::Row {
                runs,
                ..Default::default()
            });
            assert_eq!(line.runs.len(), count);
            assert!(line.runs.capacity() <= count + 1);
        }
    }
}
