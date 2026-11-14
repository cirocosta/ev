//! The one function that turns a transcript into rows.
//!
//! It rebuilds the rows of entries `from_entry..` and edits the tree in
//! place: a row that did not change keeps its `Arc`, so `Tree::diff`
//! between two snapshots reports only real changes. Rows are matched to
//! the previous ones by position; an insert before the tail shifts the
//! rest, which costs rewrites but stays correct (the fold only appends,
//! except the open turn).
//!
//! Unchanged text is not compared by content. Each row keeps a stamp of
//! the transcript string it was built from (its heap address and length);
//! the fold never rewrites a string in place without changing its length
//! or replacing the item, so equal stamps mean equal text.

use std::sync::Arc;

use ev_protocol::{Entry, Item, Note, Streamed, ToolCall, ToolCallItem, Transcript};

use super::{Kind, Row, RowBody, RowId, ToolState, text_key};
use crate::tree::Tree;

/// The address and length of the string a row's text came from.
type Stamp = (usize, usize);

fn stamp_of(text: &str) -> Stamp {
    (text.as_ptr() as usize, text.len())
}

/// Where each entry's rows start, and the stamps of the rows, so a fold
/// that touched only the open turn rewrites only that turn's rows.
#[derive(Default)]
pub(crate) struct EntryIndex {
    /// The first row of each derived entry.
    starts: Vec<usize>,
    /// One per row, parallel to the tree.
    stamps: Vec<Stamp>,
    /// The row after the last entry's rows; the stream tail follows it.
    rows_end: usize,
}

/// What a row will hold, borrowed from the transcript until it is known
/// to differ from the row already there.
enum Cand<'a> {
    Setup(&'a str),
    TurnStart(u32),
    User(&'a str),
    Assistant(&'a str),
    Thinking(&'a str),
    Tool(&'a ToolCallItem),
    Stream(&'a str),
    TurnEnd(&'a str),
    Note(String),
}

fn tool_state(item: &ToolCallItem) -> ToolState {
    match &item.result {
        None => ToolState::Running,
        Some(r) if r.failed || r.interrupted || r.skipped => ToolState::Failed,
        Some(_) => ToolState::Done,
    }
}

impl Cand<'_> {
    fn stamp(&self) -> Stamp {
        match self {
            Self::Setup(t) | Self::User(t) | Self::Assistant(t) | Self::Thinking(t) => stamp_of(t),
            Self::Tool(item) => item.result.as_ref().map_or((0, 0), |r| stamp_of(&r.text)),
            Self::Stream(t) => (0, t.len()),
            Self::TurnStart(_) | Self::TurnEnd(_) | Self::Note(_) => (0, 0),
        }
    }

    /// Whether `body`, built from a source with stamp `old`, already says
    /// what this says (stamp `new`).
    fn matches(&self, body: &RowBody, old: Stamp, new: Stamp) -> bool {
        match (self, body) {
            (Self::Setup(_), RowBody::Setup { .. })
            | (Self::User(_), RowBody::User { .. })
            | (Self::Assistant(_), RowBody::Assistant { .. })
            | (Self::Thinking(_), RowBody::Thinking { .. }) => old == new,
            (Self::TurnStart(n), RowBody::TurnStart { turn }) => n == turn,
            (Self::Tool(item), RowBody::Tool { state, .. }) => {
                *state == tool_state(item) && old == new
            }
            // a live frame can replace the text by another of its length.
            (Self::Stream(t), RowBody::Stream { text }) => **text == **t,
            (Self::TurnEnd(s), RowBody::TurnEnd { status }) => **status == **s,
            (Self::Note(s), RowBody::Note { text }) => **text == **s,
            _ => false,
        }
    }

    fn build(&self, previous: Option<&RowBody>) -> RowBody {
        match self {
            Self::Setup(cwd) => RowBody::Setup { cwd: (*cwd).into() },
            Self::TurnStart(turn) => RowBody::TurnStart { turn: *turn },
            Self::User(text) => RowBody::User {
                text: (*text).into(),
            },
            Self::Assistant(text) => RowBody::Assistant {
                text: (*text).into(),
            },
            Self::Thinking(text) => RowBody::Thinking {
                text: (*text).into(),
            },
            Self::Tool(item) => {
                // a call's name and arguments never change: reuse them.
                let (name, summary) = match previous {
                    Some(RowBody::Tool { name, summary, .. }) => {
                        (Arc::clone(name), Arc::clone(summary))
                    }
                    _ => (
                        item.call.name.as_str().into(),
                        tool_summary(&item.call).into(),
                    ),
                };
                RowBody::Tool {
                    name,
                    summary,
                    state: tool_state(item),
                    output: item.result.as_ref().map(|r| r.text.as_str().into()),
                }
            }
            Self::Stream(text) => RowBody::Stream {
                text: (*text).into(),
            },
            Self::TurnEnd(status) => RowBody::TurnEnd {
                status: (*status).into(),
            },
            Self::Note(text) => RowBody::Note {
                text: text.as_str().into(),
            },
        }
    }
}

/// A one-line summary of a call: its command, path, or the like, else
/// its arguments.
fn tool_summary(call: &ToolCall) -> String {
    const KEYS: [&str; 6] = ["command", "path", "pattern", "query", "url", "description"];
    let text = call
        .arguments
        .as_object()
        .and_then(|args| KEYS.iter().find_map(|key| args.get(*key)?.as_str()))
        .map_or_else(|| call.arguments.to_string(), str::to_owned);
    let line = text.lines().next().unwrap_or_default();
    let end = line
        .char_indices()
        .nth(160)
        .map_or(line.len(), |(at, _)| at);
    line[..end].to_owned()
}

fn note_text(note: &Note) -> String {
    match note {
        Note::ModeTransition { transition, .. } => format!("mode: {transition:?}"),
        Note::PeerMail {
            delivered: true, ..
        } => "peer mail (delivered)".into(),
        Note::PeerMail { .. } | Note::PeerMailHistory { .. } => "peer mail".into(),
        Note::ForkCreated { .. } => "fork created".into(),
        Note::ForkOrigin { .. } => "forked from another session".into(),
        Note::DiagramRepair(_) => "diagram repair".into(),
        Note::FileEdit { .. } => "file edit".into(),
        Note::Discard { reason, .. } => format!("discarded: {reason}"),
        Note::CompactRequested { .. } => "compaction requested".into(),
        Note::Compact { .. } => "compacted".into(),
        Note::Close { .. } => "closed".into(),
        Note::Voice { .. } => "voice".into(),
        Note::Error(error) => error.to_string(),
    }
}

/// Writes rows from a position on, keeping what is already right.
struct Writer<'a> {
    rows: &'a mut Tree<Row>,
    stamps: &'a mut Vec<Stamp>,
    at: usize,
}

impl Writer<'_> {
    fn put(&mut self, id: RowId, depth: u8, cand: &Cand<'_>) {
        let new_stamp = cand.stamp();
        let previous = self
            .rows
            .get(self.at)
            .map(|row| (row, self.stamps[self.at]));
        let same_id = previous.filter(|(row, _)| row.id == id);
        if let Some((row, old_stamp)) = same_id
            && row.depth == depth
            && cand.matches(&row.body, old_stamp, new_stamp)
        {
            self.at += 1;
            return;
        }
        let row = Row {
            id,
            rev: same_id.map_or(0, |(row, _)| row.rev.wrapping_add(1)),
            depth,
            body: Arc::new(cand.build(same_id.map(|(row, _)| &*row.body))),
        };
        if self.at < self.rows.len() {
            self.rows.set(self.at, row);
            self.stamps[self.at] = new_stamp;
        } else {
            self.rows.push(row);
            self.stamps.push(new_stamp);
        }
        self.at += 1;
    }
}

/// Mixes an entry index into a turn's key, so two turns with the same
/// (or no) id still differ.
fn turn_key(turn_id: &str, entry: usize) -> u64 {
    text_key(turn_id) ^ (entry as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15)
}

/// The id of the assistant message that is the `call`th of its turn, and
/// of the stream tail before it.
fn model_id(turn_key: u64, call: usize) -> RowId {
    RowId::of(
        Kind::Model,
        turn_key ^ (call as u64).wrapping_mul(0xff51_afd7_ed55_8ccd),
    )
}

fn entry_rows(writer: &mut Writer<'_>, transcript: &Transcript, entry: usize) {
    match &transcript.entries[entry] {
        Entry::Setup(setup) => writer.put(
            RowId::of(Kind::Setup, entry as u64),
            0,
            &Cand::Setup(&setup.path),
        ),
        Entry::Note(note) => writer.put(
            RowId::of(Kind::Note, entry as u64),
            0,
            &Cand::Note(note_text(note)),
        ),
        Entry::Turn(turn) => {
            let key = turn_key(&turn.id, entry);
            let number = u32::try_from(transcript.turn_number(entry)).unwrap_or(u32::MAX);
            writer.put(RowId::of(Kind::TurnStart, key), 0, &Cand::TurnStart(number));
            // the next assistant message to meet among the turn's calls.
            let mut call = 0;
            for (at, item) in turn.items.iter().enumerate() {
                let position = key ^ (at as u64 + 1).wrapping_mul(0xc4ce_b9fe_1a85_ec53);
                match item {
                    Item::User { seq, text, .. } => {
                        writer.put(RowId::of(Kind::User, *seq), 1, &Cand::User(text));
                    }
                    Item::Assistant { text, .. } => {
                        while call < turn.calls.len() && turn.calls[call].item != Some(at) {
                            call += 1;
                        }
                        writer.put(model_id(key, call), 1, &Cand::Assistant(text));
                        call += 1;
                    }
                    Item::Thinking { segment, text, .. } => {
                        writer.put(
                            RowId::of(Kind::Thinking, text_key(segment)),
                            1,
                            &Cand::Thinking(text),
                        );
                    }
                    Item::Tool(tool) => {
                        writer.put(
                            RowId::of(Kind::Tool, text_key(&tool.call.id)),
                            1,
                            &Cand::Tool(tool),
                        );
                    }
                    Item::Approval {
                        approval, decision, ..
                    } => {
                        let state = match decision {
                            None => "pending",
                            Some(d) if d.approved => "approved",
                            Some(_) => "denied",
                        };
                        let text = format!("approval: {} {state}", approval.tool);
                        writer.put(
                            RowId::of(Kind::Approval, text_key(&approval.id)),
                            1,
                            &Cand::Note(text),
                        );
                    }
                    Item::Question {
                        question, answer, ..
                    } => {
                        let state = if answer.is_some() {
                            "answered"
                        } else {
                            "waiting"
                        };
                        let text = format!("question: {state}");
                        writer.put(
                            RowId::of(Kind::Question, text_key(&question.id)),
                            1,
                            &Cand::Note(text),
                        );
                    }
                    Item::Memory { .. } => {
                        writer.put(
                            RowId::of(Kind::Note, position),
                            1,
                            &Cand::Note("memory recalled".into()),
                        );
                    }
                    Item::Note(note) => {
                        writer.put(
                            RowId::of(Kind::Note, position),
                            1,
                            &Cand::Note(note_text(note)),
                        );
                    }
                }
            }
            if let Some((_, end)) = &turn.end {
                writer.put(
                    RowId::of(Kind::TurnEnd, key),
                    0,
                    &Cand::TurnEnd(&end.status),
                );
            }
        }
    }
}

/// The id of the stream tail: that of the assistant message that will
/// replace it. With no open turn it is keyed by the entry count.
fn stream_id(transcript: &Transcript) -> RowId {
    match transcript.entries.last() {
        Some(Entry::Turn(turn)) if turn.end.is_none() => model_id(
            turn_key(&turn.id, transcript.entries.len() - 1),
            turn.calls.len(),
        ),
        _ => model_id(transcript.entries.len() as u64, usize::MAX),
    }
}

/// Rebuilds the rows of entries `from_entry..` (and the stream tail) in
/// `rows`, reusing every row whose id and content did not change.
/// `from_entry` is the first entry the folded events can have touched;
/// anything before it is trusted. `index` keeps where each entry's rows
/// start between calls.
pub(crate) fn derive(
    transcript: &Transcript,
    streamed: &Streamed,
    from_entry: usize,
    rows: &mut Tree<Row>,
    index: &mut EntryIndex,
) {
    let from = from_entry.min(index.starts.len());
    let base = index.starts.get(from).copied().unwrap_or(index.rows_end);
    index.starts.truncate(from);
    let mut writer = Writer {
        rows,
        stamps: &mut index.stamps,
        at: base,
    };
    for entry in from..transcript.entries.len() {
        index.starts.push(writer.at);
        entry_rows(&mut writer, transcript, entry);
    }
    index.rows_end = writer.at;
    if !streamed.text.is_empty() {
        writer.put(stream_id(transcript), 1, &Cand::Stream(&streamed.text));
    }
    let end = writer.at;
    rows.truncate(end);
    index.stamps.truncate(end);
}
