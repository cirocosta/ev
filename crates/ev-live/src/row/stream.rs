//! The text the model streams, as the same block rows its recorded
//! message will have.
//!
//! The rows get the ids the recorded answer's blocks will have (the
//! message's id and the block index), so when the message is recorded
//! the blocks that did not change keep their id, content and revision.
//! Only the blocks of the last top-level block carry `live`: a top-level
//! block never changes once the next one has begun, so the rows before it
//! are final.
//!
//! A delta parses only from the line where the last top-level block
//! starts, so its cost follows the size of that block, not of the answer.

use std::sync::Arc;

use super::RowId;
use super::markdown;
use super::model::{Fold, Role, Row, RowBody};

/// The rows of the streaming text, and where the next parse starts.
#[derive(Default)]
pub struct StreamState {
    id: Option<RowId>,
    depth: u8,
    rows: Vec<Row>,
    /// The rows before the last top-level block.
    frozen: usize,
    /// The byte where the last top-level block's line starts.
    tail_from: usize,
    /// The bytes of the text already read.
    parsed: usize,
}

impl StreamState {
    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    pub fn id(&self) -> Option<RowId> {
        self.id
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Forgets what was read, so the next text parses whole.
    pub fn reset(&mut self) {
        self.parsed = 0;
        self.id = None;
    }

    /// Brings the rows to `text`, the whole of the streamed text, which
    /// belongs to the message `id`. Returns the index of the first row
    /// that is new or changed, and the number of rows there were.
    pub fn update(
        &mut self,
        id: RowId,
        depth: u8,
        text: &str,
        rev: &mut impl FnMut() -> u32,
    ) -> (usize, usize) {
        let old_len = self.rows.len();
        let fresh = self.id != Some(id)
            || self.depth != depth
            || text.len() < self.parsed
            || !text.is_char_boundary(self.tail_from);
        if fresh {
            self.rows.clear();
            self.frozen = 0;
            self.tail_from = 0;
            self.parsed = 0;
            self.id = Some(id);
            self.depth = depth;
        } else if text.len() == self.parsed {
            return (old_len, old_len);
        }
        let tail = &text[self.tail_from..];
        let parsed = markdown::parse(tail, Role::Answer);
        // the last top-level block that has rows (one just begun, such as a
        // `>` with no text yet, has none): the rows before it are final.
        let count = parsed.blocks.len();
        let last = parsed.tops.iter().rev().find(|t| t.first < count);
        let (keep, next_from) = match last {
            Some(top) if top.first > 0 => (
                top.first,
                self.tail_from + tail[..top.start].rfind('\n').map_or(0, |at| at + 1),
            ),
            _ => (0, self.tail_from),
        };
        let base = self.frozen;
        let old: Vec<Row> = self.rows.drain(base..).collect();
        let mut changed = None;
        for (at, mut block) in parsed.blocks.into_iter().enumerate() {
            // only the last row can still change; the rest of the last
            // top-level block is read again but comes out the same.
            block.live = at + 1 == count;
            let index = base + at;
            let body = RowBody::Text(block);
            let row = match old.get(at) {
                Some(row) if *row.body == body && row.depth == depth => row.clone(),
                _ => {
                    changed.get_or_insert(index);
                    Row {
                        id: id.part(index as u64),
                        rev: rev(),
                        depth,
                        fold: Fold::None,
                        body: Arc::new(body),
                    }
                }
            };
            self.rows.push(row);
        }
        self.frozen = base + keep;
        self.tail_from = next_from;
        self.parsed = text.len();
        (changed.unwrap_or(self.rows.len()), old_len)
    }
}
